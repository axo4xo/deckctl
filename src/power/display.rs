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

fn gamescopectl(machine: &Machine, args: [&str; 2]) -> Result<()> {
    let runtime = machine.runtime_dir();
    let environment = machine.read(&format!("{runtime}/gamescope-environment")).unwrap_or_default();
    let socket =
        properties(&environment).get("GAMESCOPE_WAYLAND_DISPLAY").copied().unwrap_or("gamescope-0").to_string();
    let cmd = Cmd::new("gamescopectl", args).env("XDG_RUNTIME_DIR", runtime).env("GAMESCOPE_WAYLAND_DISPLAY", socket);
    machine.check(cmd).map(drop)
}

fn gamescope(machine: &Machine, lit: bool) -> Result<()> {
    let sleep = if lit { "0" } else { "1" };
    ["drm_sleep_external_screen", "drm_sleep_internal_screen"]
        .into_iter()
        .try_for_each(|output| gamescopectl(machine, [output, sleep]))
}

const KEEP_CAPTURES: usize = 20;

/// Saves what the compositor shows and returns the path on this machine.
pub fn capture(machine: &Machine) -> Result<String> {
    let directory = machine.state.join("captures");
    std::fs::create_dir_all(&directory).map_err(|e| Error::io(directory.display(), e))?;
    let path = directory.join(format!("{}.png", jiff::Timestamp::now().strftime("%Y%m%dT%H%M%SZ")));
    let text = path.to_string_lossy().into_owned();
    match backend(telemetry::gather(machine).session)? {
        Backend::Gamescope => gamescopectl(machine, ["screenshot", &text])?,
        Backend::Plasma => {
            let args = ["--user", "--quiet", "--collect", "--wait", "spectacle", "-b", "-n", "-f", "-o", &text];
            machine.check(Cmd::new("systemd-run", args).timeout(20))?;
        }
    }
    // The compositor writes in the background, so wait until the size settles.
    let size = || path.metadata().map(|m| m.len()).unwrap_or(0);
    let deadline = Instant::now() + Duration::from_secs(8);
    let mut last = 0;
    loop {
        std::thread::sleep(Duration::from_millis(150));
        let now = size();
        if now > 0 && now == last {
            break;
        }
        last = now;
        if Instant::now() >= deadline {
            return Err(Error::timeout("the compositor did not write a screenshot"));
        }
    }
    for old in crate::platform::list(&directory).into_iter().rev().skip(KEEP_CAPTURES) {
        let _ = std::fs::remove_file(old);
    }
    Ok(text)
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

/// One visible output is enough, because docks turn the other one off.
pub fn is_lit(machine: &Machine) -> bool {
    telemetry::displays(machine).iter().any(|d| d.connected == Tri::Yes && d.lit == Tri::Yes)
}

/// Certainly off. An unreadable or missing output is not dark.
pub fn is_dark(machine: &Machine) -> bool {
    !is_lit(machine) && telemetry::displays(machine).iter().any(|d| d.connected == Tri::Yes && d.lit == Tri::No)
}

/// Waits until every connected output has held the wanted state for `stable`.
pub fn verify(machine: &Machine, lit: bool, stable: Duration, timeout: Duration) -> Result<()> {
    let deadline = Instant::now() + timeout;
    let mut good_since: Option<Instant> = None;
    loop {
        let wrong = mismatched(machine, lit);
        let good = if lit { is_lit(machine) } else { wrong.is_empty() };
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

/// A lit panel at almost zero brightness still looks dead, so the result is never below 5 %.
pub fn restore_brightness(machine: &Machine, wanted: u64) -> bool {
    let (Some((now, max)), Some(dir)) = (brightness(machine), backlight(machine)) else { return false };
    let target = if wanted < max / 100 { max / 20 } else { wanted };
    now != target && std::fs::write(dir.join("brightness"), target.to_string()).is_ok()
}

pub fn ensure_visible_brightness(machine: &Machine) -> bool {
    brightness(machine).is_some_and(|(now, max)| now < max / 100 && restore_brightness(machine, now))
}
