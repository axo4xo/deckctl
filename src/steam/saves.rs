//! Versioned copies of a game's saves. A restore first copies what is there now.
use std::fs;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::platform::{Cmd, Machine, list, name};
use crate::{store, telemetry};

/// Where Windows games keep saves inside their Proton prefix.
const PREFIX_FOLDERS: [&str; 5] = ["Documents", "Saved Games", "AppData/Roaming", "AppData/Local", "AppData/LocalLow"];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SaveBackup {
    pub id: String,
    pub path: String,
    pub size_bytes: u64,
    /// Folders that are links to somewhere else. They may hold far more than saves.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped_links: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SaveRestore {
    pub restored: SaveBackup,
    /// What was there before.
    pub safety_copy: SaveBackup,
}

fn root(machine: &Machine, appid: u64) -> PathBuf {
    machine.home.join(".local/share/deckctl/saves").join(appid.to_string())
}

fn cloud_folders(machine: &Machine, appid: u64) -> Vec<PathBuf> {
    list(&super::root(machine).join("userdata"))
        .iter()
        .map(|user| user.join(appid.to_string()).join("remote"))
        .filter(|path| path.is_dir())
        .collect()
}

/// Save folders, and folders left out because they are links. Tar would store only the link, while
/// clearing the folder before a restore would empty the place it points to.
fn locations(machine: &Machine, appid: u64) -> Result<(Vec<PathBuf>, Vec<PathBuf>)> {
    let mut found = cloud_folders(machine, appid);
    if let Some(prefix) = super::proton(machine, appid)?.prefix {
        let user = PathBuf::from(prefix).join("drive_c/users/steamuser");
        found.extend(PREFIX_FOLDERS.iter().map(|f| user.join(f)).filter(|path| path.is_dir()));
    }
    let (links, folders): (Vec<_>, Vec<_>) = found.into_iter().partition(|path| path.is_symlink());
    if folders.is_empty() {
        return Err(Error::not_found(format!("found no known save location for {appid}"))
            .hint("native Linux games keep saves wherever they like, use `deckctl pull` for those"));
    }
    Ok((folders, links))
}

fn require_stopped(machine: &Machine, appid: u64) -> Result<()> {
    match telemetry::running_game(machine) {
        Some(game) if game.appid == appid => Err(Error::refused("the game is running, its saves may be half written")),
        _ => Ok(()),
    }
}

pub fn backup(machine: &Machine, appid: u64) -> Result<SaveBackup> {
    require_stopped(machine, appid)?;
    let (folders, links) = locations(machine, appid)?;
    let target = root(machine, appid);
    fs::create_dir_all(&target).map_err(|e| Error::io(target.display(), e))?;
    let id = unused_id(&target);
    let partial = target.join(format!(".{id}.partial"));
    let mut args: Vec<String> = ["--zstd", "-P", "--exclude=*/AppData/Local/Temp", "-cf"].map(String::from).to_vec();
    args.push(partial.to_string_lossy().into_owned());
    args.push("--".into());
    args.extend(folders.iter().map(|p| p.to_string_lossy().into_owned()));
    if let Err(error) = machine.check(Cmd::new("tar", args).timeout(1800)) {
        let _ = fs::remove_file(&partial);
        return Err(error);
    }
    let path = target.join(format!("{id}.tar.zst"));
    fs::rename(&partial, &path).map_err(|e| Error::io(path.display(), e))?;
    let size_bytes = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
    let skipped_links = links.iter().map(|p| p.display().to_string()).collect();
    Ok(SaveBackup { id, path: path.display().to_string(), size_bytes, skipped_links })
}

/// Two backups within one second must not share a name.
fn unused_id(target: &std::path::Path) -> String {
    let base = jiff::Timestamp::now().strftime("%Y%m%dT%H%M%SZ").to_string();
    let taken = |id: &str| target.join(format!("{id}.tar.zst")).exists();
    (0..).map(|n| if n == 0 { base.clone() } else { format!("{base}-{n}") }).find(|id| !taken(id)).unwrap_or(base)
}

/// Newest first.
pub fn list_all(machine: &Machine, appid: u64) -> Vec<SaveBackup> {
    let mut found: Vec<SaveBackup> = list(&root(machine, appid))
        .into_iter()
        .filter_map(|path| {
            Some(SaveBackup {
                id: name(&path).strip_suffix(".tar.zst")?.to_string(),
                size_bytes: fs::metadata(&path).ok()?.len(),
                path: path.display().to_string(),
                skipped_links: Vec::new(),
            })
        })
        .collect();
    found.sort_by(|a, b| b.id.cmp(&a.id));
    found
}

/// Steam uploads whatever it finds, so an old save can overwrite a newer one in the cloud.
pub fn restore(machine: &Machine, appid: u64, id: &str, accept_cloud: bool) -> Result<SaveRestore> {
    require_stopped(machine, appid)?;
    let restored = list_all(machine, appid)
        .into_iter()
        .find(|b| b.id == id)
        .ok_or_else(|| Error::not_found(format!("no save backup {id} for {appid}")))?;
    if !cloud_folders(machine, appid).is_empty() && !accept_cloud {
        return Err(Error::refused(format!("{appid} uses Steam Cloud, which may see the old save as a conflict"))
            .hint("add --accept-cloud-conflict, then pick the local files if Steam asks"));
    }
    let safety_copy = backup(machine, appid)?;
    for location in locations(machine, appid)?.0 {
        clear(&location)?;
    }
    let args = ["--zstd", "-P", "-xf", &restored.path].map(String::from);
    machine
        .check(Cmd::new("tar", args).timeout(1800))
        .map_err(|e| e.hint(format!("the state before the restore is in {}", safety_copy.path)))?;
    // The backup holds absolute paths of this machine, so prove that they landed.
    store::write_json(&root(machine, appid).join("last-restore.json"), &restored)?;
    Ok(SaveRestore { restored, safety_copy })
}

/// Empties a folder that was just backed up, so files from the newer state do not mix in.
fn clear(folder: &std::path::Path) -> Result<()> {
    for path in list(folder) {
        // The backup leaves Temp out, so the restore must leave it alone too.
        if name(&path) == "Temp" {
            continue;
        }
        let result =
            if path.is_dir() && !path.is_symlink() { fs::remove_dir_all(&path) } else { fs::remove_file(&path) };
        result.map_err(|e| Error::io(path.display(), e))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Arc;

    use super::*;
    use crate::platform::{FakeRunner, RealRunner, Runner};

    /// Real tar with a fixture home. macOS has no --zstd problem: bsdtar knows it too.
    fn deck(dir: &Path) -> Machine {
        let steam = dir.join("home/deck/.local/share/Steam");
        fs::create_dir_all(steam.join("userdata/1/620/remote")).unwrap();
        fs::create_dir_all(steam.join("steamapps")).unwrap();
        let folders = format!("\"libraryfolders\" {{ \"0\" {{ \"path\" \"{}\" }} }}", steam.display());
        fs::write(steam.join("steamapps/libraryfolders.vdf"), folders).unwrap();
        let runner = FakeRunner::default().on_call("tar", |cmd| RealRunner.run(cmd));
        Machine::fixture(dir, &dir.join("state"), Arc::new(runner))
    }

    #[test]
    fn a_restore_keeps_the_newer_save_and_warns_about_the_cloud() {
        let dir = tempfile::tempdir().unwrap();
        let machine = deck(dir.path());
        let folder = dir.path().join("home/deck/.local/share/Steam/userdata/1/620/remote");
        fs::write(folder.join("slot1"), "old").unwrap();
        let first = backup(&machine, 620).unwrap();
        fs::write(folder.join("slot1"), "new").unwrap();
        fs::write(folder.join("slot2"), "new").unwrap();
        assert_eq!(restore(&machine, 620, &first.id, false).unwrap_err().kind, crate::error::Kind::Refused);
        assert_eq!(fs::read_to_string(folder.join("slot1")).unwrap(), "new");
        let result = restore(&machine, 620, &first.id, true).unwrap();
        assert_eq!(fs::read_to_string(folder.join("slot1")).unwrap(), "old");
        assert!(!folder.join("slot2").exists());
        restore(&machine, 620, &result.safety_copy.id, true).unwrap();
        assert_eq!(fs::read_to_string(folder.join("slot2")).unwrap(), "new");
        assert!(backup(&machine, 999).is_err());
    }

    #[test]
    fn a_linked_folder_is_neither_copied_nor_emptied() {
        let dir = tempfile::tempdir().unwrap();
        let machine = deck(dir.path());
        let user = dir.path().join("home/deck/.local/share/Steam/steamapps/compatdata/620/pfx/drive_c/users/steamuser");
        let documents = dir.path().join("home/deck/Documents");
        fs::create_dir_all(&user).unwrap();
        fs::create_dir_all(&documents).unwrap();
        fs::write(documents.join("thesis.txt"), "years of work").unwrap();
        std::os::unix::fs::symlink(&documents, user.join("Documents")).unwrap();
        let first = backup(&machine, 620).unwrap();
        assert_eq!(first.skipped_links.len(), 1);
        restore(&machine, 620, &first.id, true).unwrap();
        assert_eq!(fs::read_to_string(documents.join("thesis.txt")).unwrap(), "years of work");
    }
}
