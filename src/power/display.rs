//! Real panel power through the running compositor, verified against the kernel.
//!
//! Never run `gamescopectl drm_sleep_*` without a value: reading it that way switches the panel on.
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::platform::{Cmd, Machine, properties, read_trimmed};
use crate::telemetry::{self, SessionKind, Tri};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Backend {
    Gamescope,
    Plasma,
}

pub fn backend(session: SessionKind) -> Result<Backend> {
    match session {
        SessionKind::Gamescope => Ok(Backend::Gamescope),
        SessionKind::Plasma => Ok(Backend::Plasma),
        SessionKind::None | SessionKind::Unknown => {
            Err(Error::unsupported("no graphical session is running, so there is no display control"))
        }
    }
}

pub fn set(machine: &Machine, backend: Backend, lit: bool) -> Result<()> {
    match backend {
        Backend::Gamescope => gamescope(machine, lit),
        Backend::Plasma => plasma(machine, lit),
    }
}

fn gamescope(machine: &Machine, lit: bool) -> Result<()> {
    let runtime = machine.runtime_dir();
    let environment = machine.read(&format!("{runtime}/gamescope-environment")).unwrap_or_default();
    let socket =
        properties(&environment).get("GAMESCOPE_WAYLAND_DISPLAY").copied().unwrap_or("gamescope-0").to_string();
    let sleep = if lit { "0" } else { "1" };
    for output in ["drm_sleep_external_screen", "drm_sleep_internal_screen"] {
        let cmd = Cmd::new("gamescopectl", [output, sleep])
            .env("XDG_RUNTIME_DIR", runtime.clone())
            .env("GAMESCOPE_WAYLAND_DISPLAY", socket.clone());
        machine.check(cmd)?;
    }
    Ok(())
}

fn plasma(machine: &Machine, lit: bool) -> Result<()> {
    let environment = machine.check(machine.user_systemctl(["show-environment"]))?;
    let display = properties(&environment)
        .get("WAYLAND_DISPLAY")
        .map(|d| d.to_string())
        .ok_or_else(|| Error::unsupported("Plasma has no Wayland display"))?;
    let cmd = Cmd::new("kscreen-doctor", ["--dpms", if lit { "on" } else { "off" }])
        .env("XDG_RUNTIME_DIR", machine.runtime_dir())
        .env("WAYLAND_DISPLAY", display);
    machine.check(cmd).map(drop)
}

/// Connected outputs that are not in the wanted state. Unknown counts as wrong.
pub fn mismatched(machine: &Machine, lit: bool) -> Vec<String> {
    let wanted = if lit { Tri::Yes } else { Tri::No };
    telemetry::displays(machine)
        .into_iter()
        .filter(|d| d.connected == Tri::Yes && d.lit != wanted)
        .map(|d| d.connector)
        .collect()
}

/// Waits until every connected output has held the wanted state for `stable`.
/// When lighting up, one visible output is enough, because docks turn the other one off.
pub fn verify(machine: &Machine, lit: bool, stable: Duration, timeout: Duration) -> Result<()> {
    let deadline = Instant::now() + timeout;
    let mut good_since: Option<Instant> = None;
    loop {
        let wrong = mismatched(machine, lit);
        let connected = telemetry::displays(machine).iter().filter(|d| d.connected == Tri::Yes).count();
        let good = if lit { connected > wrong.len() } else { wrong.is_empty() };
        match (good, good_since) {
            (true, Some(since)) if since.elapsed() >= stable => return Ok(()),
            (true, None) => good_since = Some(Instant::now()),
            (true, Some(_)) => {}
            (false, _) => good_since = None,
        }
        if Instant::now() >= deadline {
            let wanted = if lit { "on" } else { "off" };
            return Err(Error::unsupported(format!(
                "the kernel does not show the display as {wanted}: {}",
                wrong.join(", ")
            )));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn backlight(machine: &Machine) -> Option<std::path::PathBuf> {
    machine.list("/sys/class/backlight").into_iter().next()
}

pub fn brightness(machine: &Machine) -> Option<(u64, u64)> {
    let dir = backlight(machine)?;
    let read = |file: &str| read_trimmed(&dir.join(file))?.parse().ok();
    Some((read("brightness")?, read("max_brightness")?))
}

/// Only for recovery: a lit panel at almost zero brightness still looks dead.
pub fn ensure_visible_brightness(machine: &Machine) -> bool {
    let (Some((now, max)), Some(dir)) = (brightness(machine), backlight(machine)) else { return false };
    let floor = max / 20;
    now < floor && std::fs::write(dir.join("brightness"), floor.to_string()).is_ok()
}
