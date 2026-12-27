//! Versioned releases. Uploads go to `incoming`, and one symlink rename activates them.
use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::config::{check_name, check_relative};
use crate::error::{Error, Result};
use crate::modes::state;
use crate::platform::{Cmd, Machine, list, name};
use crate::store;
use crate::telemetry::hex;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Entry {
    File { sha256: String, executable: bool },
    Link { target: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Release {
    pub id: String,
    pub project: String,
    pub commit: Option<String>,
    /// Built from a tree with uncommitted changes, so the commit does not describe it fully.
    pub dirty: bool,
    pub created_at: i64,
    pub launch: Vec<String>,
    pub frame_log: Option<String>,
    pub files: BTreeMap<String, Entry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Prepared {
    /// This exact release is already there, nothing needs an upload.
    pub present: bool,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Summary {
    pub id: String,
    pub commit: Option<String>,
    pub dirty: bool,
    pub created_at: i64,
    pub current: bool,
    pub previous: bool,
}

/// Every file with its checksum. The same function runs on both machines.
pub fn manifest(root: &Path) -> Result<BTreeMap<String, Entry>> {
    let mut files = BTreeMap::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(directory) = pending.pop() {
        for path in list(&directory) {
            let relative = path.strip_prefix(root).unwrap_or(&path);
            let key = relative
                .to_str()
                .ok_or_else(|| Error::unsupported(format!("{} is not UTF-8", relative.display())))?
                .to_string();
            if matches!(name(&path).as_str(), ".DS_Store") || name(&path).starts_with("._") {
                continue;
            }
            let kind = fs::symlink_metadata(&path).map_err(|e| Error::io(path.display(), e))?;
            if kind.is_symlink() {
                let target = fs::read_link(&path).map_err(|e| Error::io(path.display(), e))?;
                if !stays_inside(relative, &target) {
                    return Err(Error::unsupported(format!("{key} links to {} outside", target.display())));
                }
                files.insert(key, Entry::Link { target: target.to_string_lossy().into_owned() });
            } else if kind.is_dir() {
                pending.push(path);
            } else if kind.is_file() {
                let executable = kind.permissions().mode() & 0o100 != 0;
                files.insert(key, Entry::File { sha256: store::sha256_file(&path)?, executable });
            } else {
                return Err(Error::unsupported(format!("{key} is not a regular file")));
            }
        }
    }
    Ok(files)
}

fn stays_inside(link: &Path, target: &Path) -> bool {
    let mut depth = link.components().count() as i64 - 1;
    target.components().all(|part| {
        depth += match part {
            Component::Normal(_) => 1,
            Component::CurDir => 0,
            Component::ParentDir => -1,
            Component::RootDir | Component::Prefix(_) => return false,
        };
        depth >= 0
    })
}

impl Release {
    pub fn new(project: &str, commit: Option<String>, dirty: bool, launch: &[String], output: &Path) -> Result<Self> {
        let files = manifest(output)?;
        let digest = hex(&Sha256::digest(serde_json::to_vec(&(&files, launch))?));
        let base = commit.as_deref().map_or("nogit", |c| &c[..c.len().min(12)]);
        let release = Self {
            id: format!("{base}{}-{}", if dirty { "-dirty" } else { "" }, &digest[..10]),
            project: project.into(),
            commit,
            dirty,
            created_at: store::now(),
            launch: launch.to_vec(),
            frame_log: None,
            files,
        };
        release.validate()?;
        Ok(release)
    }

    pub fn program(&self) -> &str {
        self.launch.first().map_or("", |p| p.trim_start_matches("./"))
    }

    fn validate(&self) -> Result<()> {
        check_name("project", &self.project)?;
        check_id(&self.id)?;
        for path in self.files.keys().chain(&self.frame_log) {
            check_relative("release file", path)?;
        }
        match self.files.get(self.program()) {
            Some(Entry::File { executable: false, .. }) => {
                Err(Error::config(format!("{} is not executable", self.program())))
            }
            Some(_) => Ok(()),
            None => Err(Error::config(format!("the build output has no {}", self.program()))
                .hint("`launch` is relative to `output`")),
        }
    }
}

fn check_id(id: &str) -> Result<()> {
    let valid = !id.is_empty() && id.len() <= 80 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    if valid { Ok(()) } else { Err(Error::usage(format!("\"{id}\" is not a release ID"))) }
}

pub fn root(machine: &Machine, project: &str) -> Result<PathBuf> {
    check_name("project", project)?;
    Ok(machine.home.join(".local/share/deckctl/projects").join(project))
}

fn link(root: &Path, which: &str) -> Option<String> {
    let id = name(&fs::read_link(root.join(which)).ok()?);
    root.join("releases").join(&id).is_dir().then_some(id)
}

fn point(root: &Path, which: &str, id: &str) -> Result<()> {
    let partial = root.join(format!(".{which}.partial"));
    let _ = fs::remove_file(&partial);
    std::os::unix::fs::symlink(Path::new("releases").join(id), &partial)
        .and_then(|()| fs::rename(&partial, root.join(which)))
        .map_err(|e| Error::io(root.join(which).display(), e))
}

fn first_difference(wanted: &Release, found: &BTreeMap<String, Entry>) -> Option<String> {
    let damaged = wanted.files.iter().find(|(path, entry)| found.get(*path) != Some(entry)).map(|(path, _)| path);
    damaged.or_else(|| found.keys().find(|path| !wanted.files.contains_key(*path))).cloned()
}

/// Games may add saves and logs next to their files, that does not make a release damaged.
fn is_intact(release: &Release, directory: &Path) -> bool {
    directory.is_dir()
        && manifest(directory).is_ok_and(|found| release.files.iter().all(|(path, e)| found.get(path) == Some(e)))
}

/// Seeds the upload directory from the current release, so rsync only sends what changed.
pub fn prepare(machine: &Machine, release: &Release) -> Result<Prepared> {
    release.validate()?;
    let root = root(machine, &release.project)?;
    let _lock = state::lock(machine, &format!("project-{}", release.project))?;
    let installed = root.join("releases").join(&release.id);
    if is_intact(release, &installed) {
        return Ok(Prepared { present: true, path: installed.display().to_string() });
    }
    let incoming = root.join("incoming");
    if incoming.exists() {
        fs::remove_dir_all(&incoming).map_err(|e| Error::io(incoming.display(), e))?;
    }
    fs::create_dir_all(&incoming).map_err(|e| Error::io(incoming.display(), e))?;
    if let Some(current) = link(&root, "current") {
        let from = root.join("releases").join(current).join(".");
        let args =
            ["-a", "--reflink=auto", "--", &from.to_string_lossy(), &incoming.to_string_lossy()].map(String::from);
        machine.check(Cmd::new("cp", args).timeout(600))?;
    }
    Ok(Prepared { present: false, path: incoming.display().to_string() })
}

/// Verifies every checksum before the release becomes visible.
pub fn activate(machine: &Machine, release: &Release, keep: usize) -> Result<Vec<Summary>> {
    release.validate()?;
    let root = root(machine, &release.project)?;
    let _lock = state::lock(machine, &format!("project-{}", release.project))?;
    let installed = root.join("releases").join(&release.id);
    if !is_intact(release, &installed) {
        let incoming = root.join("incoming");
        if let Some(path) = first_difference(release, &manifest(&incoming)?) {
            return Err(Error::command(format!("{path} did not arrive intact, the current release stays active")));
        }
        fs::create_dir_all(root.join("releases")).map_err(|e| Error::io(root.display(), e))?;
        if installed.exists() {
            fs::remove_dir_all(&installed).map_err(|e| Error::io(installed.display(), e))?;
        }
        fs::rename(&incoming, &installed).map_err(|e| Error::io(installed.display(), e))?;
    }
    store::write_json(&root.join("releases").join(format!("{}.json", release.id)), release)?;
    let before = link(&root, "current").filter(|id| *id != release.id);
    point(&root, "current", &release.id)?;
    if let Some(before) = before {
        point(&root, "previous", &before)?;
    }
    for old in summaries(&root).into_iter().filter(|s| !s.current && !s.previous).skip(keep.saturating_sub(2)) {
        let _ = fs::remove_dir_all(root.join("releases").join(&old.id));
        let _ = fs::remove_file(root.join("releases").join(format!("{}.json", old.id)));
    }
    Ok(summaries(&root))
}

/// Swaps current and previous, so a second rollback returns.
pub fn rollback(machine: &Machine, project: &str) -> Result<Vec<Summary>> {
    let root = root(machine, project)?;
    let _lock = state::lock(machine, &format!("project-{project}"))?;
    let (Some(current), Some(previous)) = (link(&root, "current"), link(&root, "previous")) else {
        return Err(Error::not_found(format!("{project} has no previous release")));
    };
    point(&root, "current", &previous)?;
    point(&root, "previous", &current)?;
    Ok(summaries(&root))
}

pub fn list_all(machine: &Machine, project: &str) -> Result<Vec<Summary>> {
    Ok(summaries(&root(machine, project)?))
}

/// Newest first.
fn summaries(root: &Path) -> Vec<Summary> {
    let (current, previous) = (link(root, "current"), link(root, "previous"));
    let mut found: Vec<Summary> = list(&root.join("releases"))
        .iter()
        .filter(|path| path.extension().is_some_and(|e| e == "json"))
        .filter_map(|path| store::read_json::<Release>(path).ok()?)
        .map(|r| Summary {
            current: current.as_ref() == Some(&r.id),
            previous: previous.as_ref() == Some(&r.id),
            id: r.id,
            commit: r.commit,
            dirty: r.dirty,
            created_at: r.created_at,
        })
        .collect();
    found.sort_by(|a, b| (b.created_at, &b.id).cmp(&(a.created_at, &a.id)));
    found
}

/// The active release and its directory.
pub fn current(machine: &Machine, project: &str) -> Result<(PathBuf, Release)> {
    let root = root(machine, project)?;
    let id = link(&root, "current").ok_or_else(|| {
        Error::not_found(format!("{project} was never deployed")).hint(format!("deckctl deploy {project}"))
    })?;
    let release = store::read_json(&root.join("releases").join(format!("{id}.json")))?
        .ok_or_else(|| Error::not_found(format!("release {id} has no description")))?;
    Ok((root.join("releases").join(id), release))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::platform::FakeRunner;

    fn build(dir: &Path, content: &str) -> PathBuf {
        let output = dir.join("out");
        fs::create_dir_all(output.join("data")).unwrap();
        fs::write(output.join("game"), content).unwrap();
        fs::set_permissions(output.join("game"), PermissionsExt::from_mode(0o755)).unwrap();
        fs::write(output.join("data/a b.txt"), "same").unwrap();
        output
    }

    /// Stands in for rsync.
    fn deploy(machine: &Machine, output: &Path, commit: &str) -> Result<Vec<Summary>> {
        let release = Release::new("demo", Some(commit.into()), false, &["./game".into()], output)?;
        let prepared = prepare(machine, &release)?;
        if !prepared.present {
            fs::create_dir_all(Path::new(&prepared.path).join("data")).unwrap();
            for file in ["game", "data/a b.txt"] {
                fs::copy(output.join(file), Path::new(&prepared.path).join(file)).unwrap();
            }
        }
        activate(machine, &release, 3)
    }

    fn machine(dir: &Path) -> Machine {
        Machine::fixture(&dir.join("root"), &dir.join("state"), Arc::new(FakeRunner::default().on("cp", "")))
    }

    #[test]
    fn releases_activate_roll_back_and_get_pruned() {
        let dir = tempfile::tempdir().unwrap();
        let machine = machine(dir.path());
        for (i, commit) in ["aaaa", "bbbb", "cccc", "dddd"].iter().enumerate() {
            deploy(&machine, &build(dir.path(), &format!("v{i}")), commit).unwrap();
        }
        let content = || fs::read_to_string(current(&machine, "demo").unwrap().0.join("game")).unwrap();
        assert_eq!(content(), "v3");
        assert_eq!(list_all(&machine, "demo").unwrap().len(), 3);
        rollback(&machine, "demo").unwrap();
        assert_eq!(content(), "v2");
        rollback(&machine, "demo").unwrap();
        assert_eq!(content(), "v3");
        // The same build again is recognized and changes nothing.
        let before = list_all(&machine, "demo").unwrap();
        deploy(&machine, &build(dir.path(), "v3"), "dddd").unwrap();
        assert_eq!(list_all(&machine, "demo").unwrap().len(), before.len());
    }

    #[test]
    fn a_damaged_upload_is_never_activated() {
        let dir = tempfile::tempdir().unwrap();
        let machine = machine(dir.path());
        let output = build(dir.path(), "good");
        deploy(&machine, &output, "aaaa").unwrap();
        fs::write(output.join("game"), "new").unwrap();
        let release = Release::new("demo", Some("bbbb".into()), false, &["game".into()], &output).unwrap();
        let path = PathBuf::from(prepare(&machine, &release).unwrap().path);
        fs::write(path.join("game"), "ne").unwrap();
        assert!(activate(&machine, &release, 3).is_err());
        assert_eq!(current(&machine, "demo").unwrap().1.commit.as_deref(), Some("aaaa"));
    }

    #[test]
    fn unsafe_releases_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let output = build(dir.path(), "x");
        let make = |launch: &str| Release::new("demo", None, true, &[launch.into()], &output);
        assert!(make("./missing").is_err());
        assert!(make("data/a b.txt").is_err(), "not executable");
        let mut release = make("game").unwrap();
        release.id = "../../x".into();
        assert!(prepare(&machine(dir.path()), &release).is_err());
        std::os::unix::fs::symlink("data/../game", output.join("fine")).unwrap();
        assert!(manifest(&output).is_ok());
        std::os::unix::fs::symlink("../secret", output.join("escape")).unwrap();
        assert!(manifest(&output).is_err());
    }
}
