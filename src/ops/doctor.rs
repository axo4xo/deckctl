//! Checks that run on the Deck itself.
use super::Context;
use crate::platform::{Cmd, Machine, properties};
use crate::protocol::{Check, Outcome};
use crate::telemetry::{self, Tri};

pub fn run(context: &Context) -> Vec<Check> {
    let machine = &context.machine;
    let snapshot = telemetry::gather(machine);
    let mut checks = vec![os(&snapshot), user_manager(machine), linger(machine), path(machine), sshd(machine)];
    checks.push(match snapshot.power.ac {
        Tri::Yes => Check::new("power.ac", Outcome::Ok, "running on AC"),
        Tri::No => Check::new("power.ac", Outcome::Warn, "running on battery, hosting needs AC by default"),
        Tri::Unknown => Check::new("power.ac", Outcome::Unknown, "no mains supply reported"),
    });
    for display in &snapshot.displays {
        let id = format!("display.{}", display.connector);
        checks.push(match (display.connected, display.lit) {
            (Tri::Yes, Tri::Yes) => Check::new(&id, Outcome::Ok, "connected, powered on"),
            (Tri::Yes, Tri::No) => Check::new(&id, Outcome::Ok, "connected, powered off"),
            (Tri::No, _) => Check::new(&id, Outcome::Ok, "not connected"),
            _ => Check::new(&id, Outcome::Unknown, "the kernel gave no clear state"),
        });
    }
    if crate::steam::suspend::is_stuck(machine) {
        let detail = "Steam shows only black after a refused suspend";
        checks.push(Check::new("steam.screen", Outcome::Warn, detail).fix("deckctl recover"));
    }
    for disk in snapshot.storage.iter().filter(|d| d.mount != "/") {
        let free = disk.available.value.unwrap_or(0.0);
        let outcome = if free < 5.0 { Outcome::Warn } else { Outcome::Ok };
        checks.push(Check::new(&format!("storage.{}", disk.mount), outcome, format!("{free:.0} GiB free")));
    }
    checks
}

fn os(snapshot: &telemetry::Snapshot) -> Check {
    let identity = &snapshot.identity;
    let detail = format!("{} {} on {}", identity.os, identity.os_version, identity.product);
    let supported = identity.os == "steamos" && identity.arch == "x86_64";
    Check::new("system", if supported { Outcome::Ok } else { Outcome::Warn }, detail)
}

fn user_manager(machine: &Machine) -> Check {
    match machine.run(machine.user_systemctl(["is-system-running"])) {
        Ok(output) => match output.stdout.trim() {
            "running" => Check::new("systemd.user", Outcome::Ok, "user manager is running"),
            "degraded" => {
                let failed = machine
                    .check(machine.user_systemctl(["list-units", "--failed", "--plain", "--no-legend"]))
                    .unwrap_or_default();
                let units: Vec<_> = failed.lines().filter_map(|l| l.split_whitespace().next()).collect();
                let look = format!("deckctl ssh -- systemctl --user status {}", units.join(" "));
                Check::new("systemd.user", Outcome::Warn, format!("failed units: {}", units.join(", "))).fix(look)
            }
            other => Check::new("systemd.user", Outcome::Fail, format!("user manager is {other}")),
        },
        Err(error) => Check::new("systemd.user", Outcome::Fail, error.message),
    }
}

pub fn linger_enabled(machine: &Machine) -> Option<bool> {
    let uid = machine.uid().to_string();
    let output = machine.check(Cmd::new("loginctl", ["show-user", &uid, "-p", "Linger"])).ok()?;
    properties(&output).get("Linger").map(|v| *v == "yes")
}

fn linger(machine: &Machine) -> Check {
    match linger_enabled(machine) {
        Some(true) => Check::new("systemd.linger", Outcome::Ok, "services survive a session switch"),
        Some(false) => Check::new(
            "systemd.linger",
            Outcome::Warn,
            "lingering is off, services stop if no session is open for a few seconds",
        )
        .fix("deckctl bootstrap --linger"),
        None => Check::new("systemd.linger", Outcome::Unknown, "loginctl gave no answer"),
    }
}

fn path(machine: &Machine) -> Check {
    let binary = machine.home.join(".local/bin/deckctl");
    match std::fs::read_link(&binary) {
        Ok(target) => Check::new("install.link", Outcome::Ok, format!("{} -> {}", binary.display(), target.display())),
        Err(_) => Check::new("install.link", Outcome::Warn, "~/.local/bin/deckctl is not a managed link"),
    }
}

fn sshd(machine: &Machine) -> Check {
    match machine.run(Cmd::new("systemctl", ["is-enabled", "sshd.service"])) {
        Ok(output) if output.stdout.trim() == "enabled" => {
            Check::new("ssh.service", Outcome::Ok, "sshd starts at boot, independent of Steam")
        }
        Ok(output) => Check::new("ssh.service", Outcome::Warn, format!("sshd is {}", output.stdout.trim())),
        Err(error) => Check::new("ssh.service", Outcome::Unknown, error.message),
    }
}
