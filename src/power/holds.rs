//! Sleep holds. Each one is a systemd user unit that keeps a logind inhibitor open, so it is
//! visible, has an owner, and disappears with the user manager.
use std::time::{Duration, Instant};

use crate::error::{Error, Result};
use crate::platform::{Cmd, Machine};
use crate::telemetry::{Inhibitor, inhibitors};

const PREFIX: &str = "deckctl-hold-";
pub const WHO: &str = "deckctl";

pub fn unit(owner: &str) -> String {
    format!("{PREFIX}{owner}.service")
}

pub fn acquire(machine: &Machine, owner: &str, why: &str) -> Result<bool> {
    crate::config::check_name("hold", owner)?;
    if is_active(machine, owner) {
        return Ok(false);
    }
    let unit_arg = format!("--unit={}", unit(owner));
    let why_arg = format!("--why={why}");
    let args = [
        "--user",
        "--quiet",
        "--collect",
        &unit_arg,
        "--description=deckctl sleep hold",
        "--property=Restart=on-failure",
        "--",
        "systemd-inhibit",
        "--what=sleep:idle",
        "--who=deckctl",
        &why_arg,
        "--mode=block",
        "sleep",
        "infinity",
    ];
    machine.check(Cmd::new("systemd-run", args))?;
    // A started unit is not a granted inhibitor. Ask logind.
    let deadline = Instant::now() + Duration::from_secs(3);
    while !ours(machine).iter().any(|i| i.why == why) {
        if Instant::now() >= deadline {
            release(machine, owner)?;
            return Err(Error::unsupported("logind did not grant the sleep hold"));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Ok(true)
}

pub fn release(machine: &Machine, owner: &str) -> Result<()> {
    if is_active(machine, owner) {
        machine.check(machine.user_systemctl(["stop", &unit(owner)]))?;
    }
    Ok(())
}

/// logind notices the end of a hold a moment after its unit has stopped.
pub fn all_released(machine: &Machine) -> bool {
    let deadline = Instant::now() + Duration::from_secs(2);
    while !ours(machine).is_empty() {
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    true
}

pub fn is_active(machine: &Machine, owner: &str) -> bool {
    machine.run(machine.user_systemctl(["is-active", "--quiet", &unit(owner)])).is_ok_and(|o| o.ok())
}

pub fn ours(machine: &Machine) -> Vec<Inhibitor> {
    inhibitors(machine).into_iter().filter(|i| i.who == WHO).collect()
}

/// Everything that currently blocks sleep, from any program.
pub fn blocking_sleep(machine: &Machine) -> Vec<Inhibitor> {
    inhibitors(machine)
        .into_iter()
        .filter(|i| i.mode.starts_with("block") && i.what.split(':').any(|w| w == "sleep"))
        .collect()
}
