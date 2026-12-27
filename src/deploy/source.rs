//! The project on this machine: its Git state, a clean checkout of another revision, and changes.
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::error::{Error, Result};
use crate::platform::{Cmd, Output, RealRunner, Runner, list, name};

fn git(directory: &Path, args: &[&str]) -> Result<Output> {
    let dir = directory.to_string_lossy();
    RealRunner.run(&Cmd::new("git", ["-C", &dir].into_iter().chain(args.iter().copied())).timeout(60))
}

/// Full commit ID of a revision.
pub fn resolve(directory: &Path, revision: &str) -> Result<String> {
    let output =
        git(directory, &["rev-parse", "--verify", "--quiet", "--end-of-options", &format!("{revision}^{{commit}}")])?;
    if output.ok() {
        return Ok(output.stdout.trim().to_string());
    }
    Err(Error::not_found(format!("\"{revision}\" is not a commit in {}", directory.display())))
}

/// Commit and whether anything is uncommitted. `None` outside of Git.
pub fn commit(directory: &Path) -> (Option<String>, bool) {
    let commit = resolve(directory, "HEAD").ok();
    let dirty = git(directory, &["status", "--porcelain"]).is_ok_and(|o| !o.stdout.trim().is_empty());
    (commit, dirty)
}

/// A temporary checkout that disappears with this value and leaves the working tree alone.
pub struct Checkout {
    repository: PathBuf,
    temp: PathBuf,
    pub directory: PathBuf,
}

impl Checkout {
    pub fn new(project: &Path, commit: &str) -> Result<Self> {
        let top = git(project, &["rev-parse", "--show-toplevel"])?;
        if !top.ok() {
            return Err(Error::unsupported(format!("{} is not in a Git repository", project.display())));
        }
        let repository = PathBuf::from(top.stdout.trim());
        let inner = git(project, &["rev-parse", "--show-prefix"])?.stdout.trim().to_string();
        let temp =
            std::env::temp_dir().join(format!("deckctl-{}-{}", std::process::id(), &commit[..12.min(commit.len())]));
        let output = git(&repository, &["worktree", "add", "--detach", "--quiet", &temp.to_string_lossy(), commit])?;
        if !output.ok() {
            return Err(Error::command(format!("git worktree failed: {}", output.stderr.trim())));
        }
        Ok(Self { directory: temp.join(inner), repository, temp })
    }
}

impl Drop for Checkout {
    fn drop(&mut self) {
        let _ = git(&self.repository, &["worktree", "remove", "--force", &self.temp.to_string_lossy()]);
    }
}

type Fingerprint = BTreeMap<PathBuf, (Option<SystemTime>, u64)>;

/// Source files only. Git knows what is ignored, so build directories cannot trigger a loop.
fn fingerprint(directory: &Path, output: &Path) -> Fingerprint {
    let listed =
        git(directory, &["ls-files", "-z", "--cached", "--others", "--exclude-standard"]).ok().filter(Output::ok);
    let files = match listed {
        Some(listed) => listed.stdout.split('\0').filter(|f| !f.is_empty()).map(|f| directory.join(f)).collect(),
        None => walk(directory, output),
    };
    files
        .into_iter()
        .filter(|path| !path.starts_with(output))
        .filter_map(|path| {
            let data = path.metadata().ok()?;
            Some((path, (data.modified().ok(), data.len())))
        })
        .collect()
}

fn walk(directory: &Path, output: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for path in list(directory) {
        if name(&path).starts_with('.') || path == output || path.is_symlink() {
            continue;
        }
        if path.is_dir() { files.extend(walk(&path, output)) } else { files.push(path) }
    }
    files
}

pub struct Watcher {
    directory: PathBuf,
    output: PathBuf,
    seen: Fingerprint,
}

impl Watcher {
    pub fn new(directory: &Path, output: &Path) -> Self {
        Self { seen: fingerprint(directory, output), directory: directory.into(), output: output.into() }
    }

    /// Returns once something changed and then stayed quiet for a moment.
    pub fn wait(&mut self) {
        loop {
            std::thread::sleep(Duration::from_millis(700));
            if self.changed() {
                while self.changed_within(Duration::from_millis(400)) {}
                return;
            }
        }
    }

    fn changed_within(&mut self, pause: Duration) -> bool {
        std::thread::sleep(pause);
        self.changed()
    }

    pub fn changed(&mut self) -> bool {
        let now = fingerprint(&self.directory, &self.output);
        std::mem::replace(&mut self.seen, now) != self.seen
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repository() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("main.c"), "1").unwrap();
        std::fs::write(dir.path().join(".gitignore"), "target\n").unwrap();
        for args in [
            &["init", "-q"][..],
            &["add", "."],
            &["-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "-qm", "x"],
        ] {
            assert!(git(dir.path(), args).unwrap().ok(), "{args:?}");
        }
        dir
    }

    #[test]
    fn only_source_changes_count() {
        let dir = repository();
        let mut watcher = Watcher::new(dir.path(), &dir.path().join("dist"));
        std::fs::create_dir_all(dir.path().join("target")).unwrap();
        std::fs::create_dir_all(dir.path().join("dist")).unwrap();
        std::fs::write(dir.path().join("target/x.o"), "x").unwrap();
        std::fs::write(dir.path().join("dist/game"), "x").unwrap();
        assert!(!watcher.changed());
        std::fs::write(dir.path().join("main.c"), "22").unwrap();
        assert!(watcher.changed());
        assert!(!watcher.changed());
    }

    #[test]
    fn a_checkout_is_clean_and_temporary() {
        let dir = repository();
        std::fs::write(dir.path().join("main.c"), "edited").unwrap();
        let (commit, dirty) = commit(dir.path());
        assert!(dirty);
        let checkout = Checkout::new(dir.path(), &commit.unwrap()).unwrap();
        let path = checkout.directory.clone();
        assert_eq!(std::fs::read_to_string(path.join("main.c")).unwrap(), "1");
        drop(checkout);
        assert!(!path.exists());
        assert!(resolve(dir.path(), "--help").is_err());
    }
}
