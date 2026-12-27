//! Mode changes against a simulated Deck.
use std::sync::Arc;
use std::sync::atomic::Ordering;

use crate::fake::{FakeDeck, WORLD, config};
use deckctl::error::{Kind, Result};
use deckctl::modes::state::{self, Intent};
use deckctl::modes::{Action, actions, screen};
use deckctl::platform::Machine;
use serde_json::Value;

fn act(machine: &Machine, action: Action) -> Result<Value> {
    actions::perform(machine, &config(), &action, &mut |_| {})
}

fn host(name: &str) -> Action {
    Action::Host { server: name.into() }
}

fn deck() -> (Arc<FakeDeck>, Machine) {
    let deck = FakeDeck::new();
    let machine = deck.machine();
    (deck, machine)
}

const DOWN: Action = Action::Down { countdown: 0, include_reused: false };

#[test]
fn play_keeps_the_server_and_its_hold_alive() {
    let (deck, machine) = deck();
    act(&machine, host("world")).unwrap();
    let pid = deck.pid(WORLD).unwrap();
    assert!(!deck.panel_is_on());
    assert_eq!(deck.holds(), 2, "one for the server, one for headless");
    act(&machine, Action::Play).unwrap();
    assert!(deck.panel_is_on());
    assert_eq!(deck.pid(WORLD), Some(pid));
    assert_eq!(deck.holds(), 1, "the server still needs the Deck awake");
    assert!(!deck.calls().iter().any(|c| c.contains("stop world")));
}

#[test]
fn hosting_twice_changes_nothing() {
    let (deck, machine) = deck();
    act(&machine, host("world")).unwrap();
    let (pid, holds) = (deck.pid(WORLD), deck.holds());
    let again = act(&machine, host("world")).unwrap();
    assert_eq!(again["reused"], true);
    assert_eq!((deck.pid(WORLD), deck.holds()), (pid, holds));
    // Still owned by the first session, so `down` stops it.
    act(&machine, DOWN).unwrap();
    assert_eq!(deck.pid(WORLD), None);
}

#[test]
fn a_stale_timer_cannot_touch_a_later_choice() {
    let (deck, machine) = deck();
    act(&machine, Action::Headless).unwrap();
    let old = state::load(&machine).generation;
    act(&machine, Action::Play).unwrap();
    assert!(!screen::timed_restore(&machine, old).unwrap());
    assert!(deck.panel_is_on());
    // And it does not light up a newer dark session either.
    act(&machine, Action::Headless).unwrap();
    assert!(!screen::timed_restore(&machine, old).unwrap());
    assert!(!deck.panel_is_on());
}

#[test]
fn a_late_dark_job_cannot_darken_a_recovered_screen() {
    let (deck, machine) = deck();
    let session = deckctl::telemetry::gather(&machine).session;
    let generation = screen::claim_dark(&machine).unwrap();
    screen::light(&machine).unwrap();
    assert_eq!(screen::darken(&machine, session, generation).unwrap_err().kind, Kind::Refused);
    assert!(deck.panel_is_on());
}

#[test]
fn the_timer_restores_an_abandoned_dark_screen() {
    let (deck, machine) = deck();
    act(&machine, Action::Headless).unwrap();
    assert!(screen::timed_restore(&machine, state::load(&machine).generation).unwrap());
    assert!(deck.panel_is_on());
}

#[test]
fn the_timer_repeats_a_restore_that_failed() {
    let (deck, machine) = deck();
    act(&machine, Action::Headless).unwrap();
    let generation = state::load(&machine).generation;
    deck.display_broken.store(true, Ordering::Relaxed);
    assert!(act(&machine, Action::Play).is_err());
    let timer = format!("deckctl-restore-{generation}.timer");
    assert!(deck.pid(&timer).is_some(), "the safety net must survive a failed restore");
    deck.display_broken.store(false, Ordering::Relaxed);
    assert!(screen::timed_restore(&machine, generation).unwrap());
    assert!(deck.panel_is_on());
}

#[test]
fn a_failed_display_switch_keeps_the_world() {
    let (deck, machine) = deck();
    deck.display_broken.store(true, Ordering::Relaxed);
    let result = act(&machine, host("world")).unwrap();
    assert_eq!(result["screen"]["dark"], false);
    assert!(result["screen"]["degraded"].is_string());
    assert!(deck.pid(WORLD).is_some());
    assert!(!state::load(&machine).dark);
}

#[test]
fn down_leaves_foreign_services_running_and_releases_every_hold() {
    let (deck, machine) = deck();
    let pid = deck.start(WORLD);
    act(&machine, host("world")).unwrap();
    act(&machine, Action::ServerStart { server: "other".into() }).unwrap();
    act(&machine, DOWN).unwrap();
    assert_eq!(deck.pid(WORLD), Some(pid), "it ran before the session");
    assert_eq!(deck.pid("other.service"), None);
    assert_eq!(deck.holds(), 0);
    assert!(deck.panel_is_on());
    let session = state::load(&machine);
    assert_eq!((session.intent, session.resources.len()), (Intent::Handheld, 0));
}

#[test]
fn hosting_on_battery_or_without_memory_is_refused_without_leftovers() {
    let low_memory = "MemTotal: 15000000 kB\nMemAvailable: 100000 kB\n";
    for (path, text) in [("sys/class/power_supply/ACAD/online", "0"), ("proc/meminfo", low_memory)] {
        let (deck, machine) = deck();
        deck.write(path, text);
        assert_eq!(act(&machine, host("world")).unwrap_err().kind, Kind::Refused, "{path}");
        assert_eq!((deck.pid(WORLD), deck.holds()), (None, 0), "{path}");
        assert!(deck.panel_is_on());
    }
}

#[test]
fn a_running_game_is_never_hidden() {
    let (deck, machine) = deck();
    deck.write("proc/4242/comm", "reaper\n");
    deck.write("proc/4242/cmdline", "reaper\0SteamLaunch\0AppId=620\0--\0game");
    assert_eq!(act(&machine, Action::Headless).unwrap_err().kind, Kind::Refused);
    assert!(deck.panel_is_on());
}

#[test]
fn recovery_works_from_damaged_state() {
    for damage in ["", "{", "[]", "{\"version\":99}", "\u{0}\u{0}"] {
        let (deck, machine) = deck();
        act(&machine, Action::Headless).unwrap();
        let old = state::load(&machine).generation;
        deck.write("state/session.json", damage);
        actions::recover(&machine).unwrap();
        assert!(deck.panel_is_on(), "{damage:?}");
        assert!(state::load(&machine).generation > old, "older timers and jobs must lose");
    }
}

#[test]
fn recovery_makes_a_nearly_black_panel_readable() {
    let (deck, machine) = deck();
    let brightness = "sys/class/backlight/amdgpu_bl0/brightness";
    deck.write(brightness, "900");
    actions::recover(&machine).unwrap();
    let now: u64 = machine.read(&format!("/{brightness}")).unwrap().parse().unwrap();
    let max: u64 = machine.read("/sys/class/backlight/amdgpu_bl0/max_brightness").unwrap().parse().unwrap();
    assert_eq!(now, max / 20);
}
