//! Consistent world backups while the server keeps running, and restores into a separate directory.
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::Service;
use crate::error::{Error, Result};
use crate::platform::{Cmd, Machine, list, name};
use crate::{store, telemetry};

const KEEP: usize = 10;
/// Files that can be downloaded again or only matter while running.
const EXCLUDE: [&str; 6] = ["./libraries", "./versions", "./logs", "./cache", "./crash-reports", "session.lock"];
/// Live SQLite files are copied through SQLite and stored here inside the archive.
const SNAPSHOTS: &str = ".deckctl-databases";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Backup {
    pub id: String,
    pub path: String,
    pub size_bytes: u64,
    pub sha256: String,
}

fn root(machine: &Machine, server: &str) -> PathBuf {
    machine.home.join(".local/share/deckctl/backups").join(server)
}

/// Turns saving back on when dropped, whatever happened in between.
struct SavingPaused<'a>(&'a Service<'a>);

impl Drop for SavingPaused<'_> {
    fn drop(&mut self) {
        for _ in 0..3 {
            match self.0.rcon("save-on") {
                Ok(_) => return,
                Err(error) => eprintln!("save-on failed, trying again: {error}"),
            }
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
    }
}

pub fn create(service: &Service) -> Result<Backup> {
    let source = service.directory();
    if !source.is_dir() {
        return Err(Error::not_found(format!("{} does not exist", source.display())));
    }
    let target = root(service.machine, service.name);
    fs::create_dir_all(&target).map_err(|e| Error::io(target.display(), e))?;
    check_space(service.machine, &source, &target)?;
    let id = jiff::Timestamp::now().strftime("%Y%m%dT%H%M%SZ").to_string();
    let archive = target.join(format!("{id}.tar.zst"));
    let partial = target.join(format!(".{id}.partial"));
    let staging = target.join(format!(".{id}.databases"));

    let paused = match service.is_active() {
        true => {
            service.require_minecraft()?;
            service.rcon("save-off")?;
            let paused = SavingPaused(service);
            service.rcon("save-all flush")?;
            Some(paused)
        }
        false => None,
    };
    let result = snapshot_databases(service.machine, &source, &staging)
        .and_then(|databases| pack(service.machine, &source, &staging, &databases, &partial));
    drop(paused);
    let _ = fs::remove_dir_all(&staging);
    if let Err(error) = result {
        let _ = fs::remove_file(&partial);
        return Err(error);
    }
    let sha256 = store::sha256_file(&partial)?;
    fs::write(archive.with_extension("zst.sha256"), format!("{sha256}  {id}.tar.zst\n"))
        .map_err(|e| Error::io("checksum", e))?;
    fs::rename(&partial, &archive).map_err(|e| Error::io(archive.display(), e))?;
    for old in list_all(service.machine, service.name).into_iter().skip(KEEP) {
        let _ = fs::remove_file(&old.path);
        let _ = fs::remove_file(format!("{}.sha256", old.path));
    }
    let size_bytes = fs::metadata(&archive).map(|m| m.len()).unwrap_or(0);
    Ok(Backup { id, path: archive.display().to_string(), size_bytes, sha256 })
}

fn check_space(machine: &Machine, source: &Path, target: &Path) -> Result<()> {
    let used = machine.check(Cmd::new("du", ["-sb", &source.to_string_lossy()]).timeout(120))?;
    let used: u64 = used.split_whitespace().next().and_then(|v| v.parse().ok()).unwrap_or(0);
    match telemetry::disk_usage(machine, target) {
        Some(free) if free < used + (1 << 30) => Err(Error::refused("not enough free space for a backup")),
        Some(_) => Ok(()),
        None => Err(Error::command("cannot read the free space for the backup")),
    }
}

/// Relative paths of SQLite databases at any depth. Plugins like to nest them.
fn databases(source: &Path) -> Vec<PathBuf> {
    let is_database = |path: &PathBuf| {
        path.extension().is_some_and(|e| e == "db" || e == "sqlite")
            && fs::File::open(path).is_ok_and(|mut f| {
                let mut header = [0; 15];
                std::io::Read::read_exact(&mut f, &mut header).is_ok() && &header == b"SQLite format 3"
            })
    };
    let skipped = |path: &Path| {
        path.strip_prefix(source).is_ok_and(|p| EXCLUDE.iter().any(|e| e.strip_prefix("./") == p.to_str()))
    };
    let mut found = Vec::new();
    let mut folders = vec![source.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for path in list(&folder).into_iter().filter(|p| !p.is_symlink() && !skipped(p)) {
            if path.is_dir() {
                folders.push(path);
            } else if is_database(&path) {
                found.extend(path.strip_prefix(source).map(Path::to_path_buf));
            }
        }
    }
    found
}

fn snapshot_databases(machine: &Machine, source: &Path, staging: &Path) -> Result<Vec<PathBuf>> {
    let found = databases(source);
    for relative in &found {
        let copy = staging.join(SNAPSHOTS).join(relative);
        fs::create_dir_all(copy.parent().unwrap_or(staging)).map_err(|e| Error::io(staging.display(), e))?;
        let copy = copy.to_string_lossy().into_owned();
        if copy.contains('\'') {
            return Err(Error::unsupported("database paths with quotes are not supported"));
        }
        let args = [
            "-readonly".to_string(),
            source.join(relative).to_string_lossy().into_owned(),
            format!(".backup '{copy}'"),
        ];
        machine.check(Cmd::new("sqlite3", args).timeout(60))?;
    }
    Ok(found)
}

fn pack(machine: &Machine, source: &Path, staging: &Path, databases: &[PathBuf], partial: &Path) -> Result<()> {
    let mut args: Vec<String> = ["--zstd", "--warning=no-file-changed", "-cf"].map(String::from).to_vec();
    args.push(partial.to_string_lossy().into_owned());
    args.extend(EXCLUDE.iter().map(|e| format!("--exclude={e}")));
    for database in databases {
        // Includes -wal and -shm files. The consistent copy comes from the snapshot.
        args.push(format!("--exclude=./{}*", database.display()));
    }
    args.extend(["-C".into(), source.to_string_lossy().into_owned(), ".".into()]);
    if !databases.is_empty() {
        args.extend(["-C".into(), staging.to_string_lossy().into_owned(), SNAPSHOTS.into()]);
    }
    let output = machine.run(Cmd::new("tar", args).timeout(1800))?;
    // tar exits with 1 when a file changed while it was read, which logs may do.
    if matches!(output.code, Some(0 | 1)) {
        return Ok(());
    }
    Err(Error::command(format!("tar failed: {}", output.stderr.trim())))
}

/// Newest first.
pub fn list_all(machine: &Machine, server: &str) -> Vec<Backup> {
    let mut backups: Vec<Backup> = list(&root(machine, server))
        .into_iter()
        .filter_map(|path| {
            let id = name(&path).strip_suffix(".tar.zst")?.to_string();
            let sum = fs::read_to_string(format!("{}.sha256", path.display())).ok()?;
            Some(Backup {
                size_bytes: fs::metadata(&path).ok()?.len(),
                sha256: sum.split_whitespace().next()?.to_string(),
                path: path.display().to_string(),
                id,
            })
        })
        .collect();
    backups.sort_by(|a, b| b.id.cmp(&a.id));
    backups
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Restored {
    pub id: String,
    pub directory: String,
    pub has_world: bool,
    pub databases_checked: usize,
}

/// Never touches the live directory. The copy can be inspected or started on another port.
pub fn restore(service: &Service, id: Option<&str>) -> Result<Restored> {
    let machine = service.machine;
    let backup = list_all(machine, service.name)
        .into_iter()
        .find(|b| id.is_none_or(|id| b.id == id))
        .ok_or_else(|| Error::not_found("no such backup"))?;
    if store::sha256_file(Path::new(&backup.path))? != backup.sha256 {
        return Err(Error::command(format!("backup {} is damaged, its checksum does not match", backup.id)));
    }
    let directory = root(machine, service.name).join("restored").join(&backup.id);
    if directory.exists() {
        return Err(Error::refused(format!("{} already exists", directory.display())));
    }
    fs::create_dir_all(&directory).map_err(|e| Error::io(directory.display(), e))?;
    let args = ["--zstd", "-xf", &backup.path, "-C", &directory.to_string_lossy()];
    machine.check(Cmd::new("tar", args).timeout(1800))?;
    let snapshots = directory.join(SNAPSHOTS);
    let mut checked = 0;
    for relative in databases(&snapshots) {
        let target = directory.join(&relative);
        fs::rename(snapshots.join(&relative), &target).map_err(|e| Error::io(target.display(), e))?;
        let answer =
            machine.check(Cmd::new("sqlite3", ["-readonly", &target.to_string_lossy(), "PRAGMA integrity_check"]))?;
        if answer.trim() != "ok" {
            return Err(Error::command(format!("{} did not pass its integrity check", relative.display())));
        }
        checked += 1;
    }
    let _ = fs::remove_dir_all(&snapshots);
    Ok(Restored {
        has_world: directory.join("world/level.dat").is_file(),
        id: backup.id,
        directory: directory.display().to_string(),
        databases_checked: checked,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_databases_are_found_and_downloads_are_not_searched() {
        let dir = tempfile::tempdir().unwrap();
        for (path, content) in [
            ("a.db", "SQLite format 3\0"),
            ("plugins/AuthMe/data/authme.db", "SQLite format 3\0"),
            ("plugins/notes.db", "plain text, not a database"),
            ("libraries/x/cache.db", "SQLite format 3\0"),
        ] {
            let path = dir.path().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
        }
        let mut found = databases(dir.path());
        found.sort();
        assert_eq!(found, [Path::new("a.db"), Path::new("plugins/AuthMe/data/authme.db")]);
    }
}
