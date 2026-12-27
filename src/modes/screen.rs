//! Dark and lit transitions, serialized by generation instead of by one long lock.
use std::time::Duration;

use super::state::{self, Session};
use crate::error::{Error, Result};
use crate::platform::{Cmd, Machine};
use crate::power::display;
use crate::telemetry::{self, SessionKind};

const STABLE: Duration = Duration::from_secs(2);
const SETTLE: Duration = Duration::from_secs(8);

/// Claims a new generation for a dark transition and remembers the original brightness once.
pub fn claim_dark(machine: &Machine) -> Result<u64> {
    let brightness = display::brightness(machine).map(|(now, _)| now);
    state::update(machine, |s| {
        if !s.dark && s.original_brightness.is_none() {
            s.original_brightness = brightness;
        }
        s.generation += 1;
        s.dark = true;
        s.generation
    })
}

/// Switches the outputs off, unless somebody asked for a visible screen in the meantime.
pub fn darken(machine: &Machine, session: SessionKind, generation: u64) -> Result<()> {
    let backend = display::backend(session)?;
    {
        let _lock = state::lock(machine, "display")?;
        let current = state::load(machine);
        if current.generation != generation || !current.dark {
            return Err(Error::refused("a newer request wants the screen on"));
        }
        display::set(machine, backend, false)?;
    }
    display::verify(machine, false, STABLE, SETTLE)
}

/// Always wins: bumps the generation first, so older jobs cannot darken the screen again.
/// The old timer is only cancelled once the screen is really on.
pub fn light(machine: &Machine) -> Result<Session> {
    let previous = state::update(machine, |s| {
        let previous = s.clone();
        s.generation += 1;
        s.dark = false;
        s.original_brightness = None;
        previous
    })?;
    let _lock = state::lock(machine, "display")?;
    let session = telemetry::gather(machine).session;
    display::set(machine, display::backend(session)?, true)?;
    display::verify(machine, true, Duration::from_millis(500), SETTLE)?;
    if let Some(brightness) = previous.original_brightness {
        display::restore_brightness(machine, brightness);
    }
    if previous.dark {
        disarm_restore(machine, previous.generation);
    }
    Ok(previous)
}

pub fn timer_unit(generation: u64) -> String {
    format!("deckctl-restore-{generation}")
}

/// A timer on the Deck itself, so a lost Mac or a crashed job cannot leave a dead screen.
pub fn arm_restore(machine: &Machine, generation: u64, after: Duration) -> Result<()> {
    let exe = helper()?;
    let unit = format!("--unit={}", timer_unit(generation));
    let delay = format!("--on-active={}s", after.as_secs());
    let number = generation.to_string();
    let args = [
        "--user",
        "--quiet",
        "--collect",
        &unit,
        &delay,
        "--timer-property=AccuracySec=500ms",
        &exe,
        "internal",
        "restore",
        &number,
    ];
    machine.check(Cmd::new("systemd-run", args)).map(drop)
}

pub fn disarm_restore(machine: &Machine, generation: u64) {
    let timer = format!("{}.timer", timer_unit(generation));
    let _ = machine.run(machine.user_systemctl(["stop", &timer]));
}

/// What the timer runs. A newer dark session is left alone. If the screen should already be on
/// but is not, an earlier attempt failed, and this one repeats it.
pub fn timed_restore(machine: &Machine, generation: u64) -> Result<bool> {
    let current = state::load(machine);
    let due = if current.dark { current.generation == generation } else { !display::is_lit(machine) };
    if due {
        light(machine)?;
    }
    Ok(due)
}

pub fn helper() -> Result<String> {
    let exe = std::env::current_exe().map_err(|e| Error::io("own path", e))?;
    Ok(exe.to_string_lossy().into_owned())
}
