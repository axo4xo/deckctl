//! Everything that touches Linux goes through `Machine`, so tests can point it at a fixture tree.
pub mod runner;

use std::path::{Path, PathBuf};
use std::sync::Arc;

pub use runner::{Cmd, FakeRunner, Output, RealRunner, Runner};

use crate::error::{Error, Result};
use crate::paths;

#[derive(Clone)]
pub struct Machine {
    root: PathBuf,
    pub home: PathBuf,
    /// deckctl's own state on this machine.
    pub state: PathBuf,
    pub runner: Arc<dyn Runner>,
}

impl Machine {
    pub fn real() -> Result<Self> {
        Ok(Self {
            root: PathBuf::from("/"),
            home: paths::home()?,
            state: paths::state_dir()?,
            runner: Arc::new(RealRunner),
        })
    }

    pub fn fixture(root: &Path, state: &Path, runner: Arc<dyn Runner>) -> Self {
        Self { root: root.to_path_buf(), home: root.join("home/deck"), state: state.to_path_buf(), runner }
    }

    pub fn path(&self, absolute: &str) -> PathBuf {
        self.root.join(absolute.trim_start_matches('/'))
    }

    pub fn read(&self, absolute: &str) -> Option<String> {
        read_trimmed(&self.path(absolute))
    }

    pub fn list(&self, absolute: &str) -> Vec<PathBuf> {
        list(&self.path(absolute))
    }

    pub fn expand(&self, path: &str) -> PathBuf {
        match path.strip_prefix("~/") {
            Some(rest) => self.home.join(rest),
            None if path == "~" => self.home.clone(),
            None => PathBuf::from(path),
        }
    }

    pub fn run(&self, cmd: Cmd) -> Result<Output> {
        self.runner.run(&cmd)
    }

    pub fn check(&self, cmd: Cmd) -> Result<String> {
        self.runner.check(&cmd)
    }

    pub fn user_systemctl<'a>(&self, args: impl IntoIterator<Item = &'a str>) -> Cmd {
        Cmd::new("systemctl", ["--user", "--no-pager"].into_iter().chain(args))
            .env("XDG_RUNTIME_DIR", self.runtime_dir())
    }

    /// SSH sessions usually have this set, a fixed remote command may not.
    pub fn runtime_dir(&self) -> String {
        std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| format!("/run/user/{}", self.uid()))
    }

    pub fn uid(&self) -> u32 {
        self.read("/proc/self/status")
            .and_then(|text| field(&text, "Uid:").and_then(|v| v.split_whitespace().next()?.parse().ok()))
            .unwrap_or(1000)
    }
}

/// The log of one user unit without journald's own prefixes.
pub fn journal(unit: &str, follow: bool, lines: u32) -> Cmd {
    let lines = lines.to_string();
    let mut args = vec!["--user", "--no-pager", "-o", "cat", "-n", &lines, "-u", unit];
    if follow {
        args.push("-f");
    }
    Cmd::new("journalctl", args)
}

pub fn read_trimmed(path: &Path) -> Option<String> {
    std::fs::read_to_string(path).ok().map(|text| text.trim().to_string())
}

pub fn list(path: &Path) -> Vec<PathBuf> {
    let mut entries: Vec<_> =
        std::fs::read_dir(path).map(|dir| dir.flatten().map(|entry| entry.path()).collect()).unwrap_or_default();
    entries.sort();
    entries
}

pub fn name(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

/// The rest of the first line that starts with `key`.
pub fn field<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    text.lines().find_map(|line| line.strip_prefix(key)).map(str::trim)
}

/// `KEY=value` output from systemctl show, os-release and uevent files.
pub fn properties(text: &str) -> std::collections::BTreeMap<&str, &str> {
    text.lines()
        .filter_map(|line| line.split_once('='))
        .map(|(key, value)| (key.trim(), value.trim().trim_matches('"')))
        .collect()
}

pub fn require_linux() -> Result<()> {
    if cfg!(target_os = "linux") {
        return Ok(());
    }
    Err(Error::unsupported("this operation runs on the Deck, not on this machine"))
}
