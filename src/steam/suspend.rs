//! Steam draws only black from the moment it asks for a suspend until the Deck wakes up. If the
//! suspend is refused, nothing ever wakes up, and neither light nor buttons bring the picture back.
use std::time::{Duration, Instant};

use super::root;
use crate::error::{Error, Result};
use crate::modes::state;
use crate::platform::Machine;
use crate::telemetry;

const LAUNCHER: &str = "steam-launcher.service";
pub const RESTARTED: &str =
    "Steam was stuck on a black screen after a refused suspend and was restarted. It may ask for your PIN";
/// A suspend that really happens looks the same for a moment.
const REAL_SUSPEND: Duration = Duration::from_secs(3);
const START_LIMIT: Duration = Duration::from_secs(40);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Suspending,
    Drawing,
}

/// The newest entry that says what Steam's interface does, with its local time.
fn latest(log: &str) -> Option<(Phase, &str)> {
    log.lines().rev().find_map(|line| {
        let phase = if line.contains("SuspendResume: PrepareForSystemSuspend succeeded") {
            Phase::Suspending
        } else if line.contains("SuspendResume: Received resume request") || line.contains("SuspendResumeStore") {
            Phase::Drawing
        } else {
            return None;
        };
        Some((phase, line.strip_prefix('[')?.split_once(']')?.0))
    })
}

/// Local start time in the format of Steam's log. `Sun 2026-12-27 22:24:36 CET` without the ends.
fn started(machine: &Machine) -> Option<String> {
    let cmd = machine.user_systemctl(["show", "--property=ActiveEnterTimestamp", "--value", LAUNCHER]);
    let text = machine.check(cmd).ok()?;
    let mut words = text.split_whitespace().skip(1);
    Some(format!("{} {}", words.next()?, words.next()?))
}

/// The phase of the Steam that runs now. Entries of an earlier one do not count.
fn phase(machine: &Machine) -> Option<Phase> {
    let started = started(machine)?;
    let log = std::fs::read(root(machine).join("logs/webhelper_js.txt")).ok()?;
    let log = String::from_utf8_lossy(&log);
    latest(&log).filter(|(_, at)| *at >= started.as_str()).map(|(phase, _)| phase)
}

pub fn is_stuck(machine: &Machine) -> bool {
    phase(machine) == Some(Phase::Suspending)
}

/// Restarts a stuck Steam and waits until it draws again. Returns whether that was necessary.
/// A running game would die with it, so then this only reports the problem.
pub fn repair(machine: &Machine) -> Result<bool> {
    if !is_stuck(machine) {
        return Ok(false);
    }
    std::thread::sleep(REAL_SUSPEND);
    // Several buttons may ask at once. The second one finds a healthy Steam.
    let _lock = state::lock(machine, "steam-restart")?;
    if !is_stuck(machine) {
        return Ok(false);
    }
    if let Some(game) = telemetry::running_game(machine) {
        return Err(Error::refused(format!(
            "Steam shows only black after a refused suspend, and restarting it would end game {}",
            game.appid
        ))
        .hint(format!("quit it with `deckctl stop {}`, then run `deckctl recover`", game.appid)));
    }
    machine.check(machine.user_systemctl(["restart", LAUNCHER]).timeout(90))?;
    let deadline = Instant::now() + START_LIMIT;
    while phase(machine) != Some(Phase::Drawing) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(250));
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_newest_entry_counts() {
        let start = "[2026-12-27 16:51:12] SteamUI: INFO: SuspendResumeStore - 1.1ms\n";
        let asked = "[2026-12-27 22:18:55] SteamUI: INFO: SuspendResume: PrepareForSystemSuspend succeeded\n";
        let woke = "[2026-12-27 22:30:00] SteamUI: INFO: SuspendResume: Received resume request\n";
        let noise = "[2026-12-27 23:00:00] SteamUI: VERBOSE: something else\nno time at all\n";
        let newest = |parts: &[&str]| latest(&parts.concat()).map(|(phase, at)| (phase, at.to_string()));
        assert_eq!(newest(&[noise]), None);
        assert_eq!(newest(&[start, noise]).unwrap().0, Phase::Drawing);
        assert_eq!(newest(&[start, asked, noise]), Some((Phase::Suspending, "2026-12-27 22:18:55".into())));
        assert_eq!(newest(&[start, asked, woke, noise]).unwrap().0, Phase::Drawing);
    }
}
