//! What the user asked for, kept apart from what the probes observe.
use std::fs::File;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::platform::Machine;
use crate::store;

pub const VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Intent {
    /// Nothing special. SteamOS decides about sleep and displays.
    #[default]
    Handheld,
    Headless,
    Host,
    Work,
    Media,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ResourceKind {
    Hold,
    Service,
    Route,
    Agents,
}

/// Something a session uses. `reused` resources existed before and are never torn down by deckctl.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Resource {
    pub kind: ResourceKind,
    pub name: String,
    pub reused: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Session {
    pub version: u32,
    /// Holds, services and darkness end with the boot that they belong to.
    #[serde(default)]
    pub boot: String,
    /// Grows with every display decision. A timer or job holding an older number must not act.
    pub generation: u64,
    pub intent: Intent,
    /// deckctl wants the displays dark.
    pub dark: bool,
    pub changed_at: i64,
    /// Brightness before the first dark transition of this session.
    pub original_brightness: Option<u64>,
    pub resources: Vec<Resource>,
    /// When a person last proved that a button on the Deck brings the screen back.
    pub gesture_proven_at: Option<i64>,
}

impl Session {
    pub fn uses(&self, kind: ResourceKind, name: &str) -> bool {
        self.resources.iter().any(|r| r.kind == kind && r.name == name)
    }

    /// Keeps the first record, so a repeated `host` cannot turn a reused service into an owned one.
    pub fn track(&mut self, kind: ResourceKind, name: &str, reused: bool) {
        if !self.uses(kind, name) {
            self.resources.push(Resource { kind, name: name.into(), reused });
        }
    }

    pub fn forget(&mut self, kind: ResourceKind, name: &str) {
        self.resources.retain(|r| r.kind != kind || r.name != name);
    }
}

pub fn file(machine: &Machine) -> PathBuf {
    machine.state.join("session.json")
}

/// Missing, damaged or newer state must never block recovery, so all of them read as a fresh one.
/// After a reboot only the generation and the proven button are still true.
pub fn load(machine: &Machine) -> Session {
    let boot = machine.read("/proc/sys/kernel/random/boot_id").unwrap_or_default();
    match store::read_json::<Session>(&file(machine)) {
        Ok(Some(session)) if session.version == VERSION && session.boot == boot => session,
        Ok(Some(Session { version: VERSION, generation, gesture_proven_at, .. })) => {
            Session { version: VERSION, boot, generation, gesture_proven_at, ..Session::default() }
        }
        _ => Session { version: VERSION, boot, ..Session::default() },
    }
}

/// Reads, changes and writes the state under a short lock.
pub fn update<T>(machine: &Machine, change: impl FnOnce(&mut Session) -> T) -> Result<T> {
    let _lock = lock(machine, "session")?;
    let mut session = load(machine);
    let result = change(&mut session);
    session.changed_at = store::now();
    store::write_json(&file(machine), &session)?;
    Ok(result)
}

/// Holds an advisory file lock until dropped.
pub fn lock(machine: &Machine, name: &str) -> Result<File> {
    let file = lock_file(machine, name)?;
    file.lock().map_err(|e| Error::io(format!("{name} lock"), e))?;
    Ok(file)
}

pub fn lock_file(machine: &Machine, name: &str) -> Result<File> {
    let path = machine.state.join(format!("{name}.lock"));
    std::fs::create_dir_all(&machine.state).map_err(|e| Error::io(machine.state.display(), e))?;
    File::options().create(true).write(true).truncate(false).open(&path).map_err(|e| Error::io(path.display(), e))
}
