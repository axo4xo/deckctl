//! There must always be a way back from a dark screen, and nothing may stay behind by accident.
use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use deckctl::agents::{self, Admission};
use deckctl::config::Config;
use deckctl::error::Result;
use deckctl::modes::{Action, actions, jobs, screen, state};
use deckctl::platform::Machine;
use serde_json::Value;

use crate::fake::{FakeDeck, WORLD, config};

const DOWN: Action = Action::Down { countdown: 0, include_reused: false };

fn act(machine: &Machine, action: Action) -> Result<Value> {
    actions::perform(machine, &config(), &action, &mut |_| {})
}

fn host() -> Action {
    Action::Host { server: "world".into() }
}

fn dark_deck() -> (Arc<FakeDeck>, Machine) {
    let deck = FakeDeck::new();
    let machine = deck.machine();
    act(&machine, Action::Headless).unwrap();
    assert!(!deck.panel_is_on() && deck.has_restore_timer());
    (deck, machine)
}

#[test]
fn a_full_disk_does_not_keep_the_screen_dark() {
    type Way = fn(&Machine) -> bool;
    let ways: [Way; 3] = [
        |m| screen::light(m).is_ok(),
        |m| screen::timed_restore(m, state::load(m).generation).is_ok(),
        |m| actions::recover(m).is_ok(),
    ];
    for way in ways {
        let (deck, machine) = dark_deck();
        std::fs::set_permissions(&machine.state, PermissionsExt::from_mode(0o555)).unwrap();
        let worked = way(&machine);
        std::fs::set_permissions(&machine.state, PermissionsExt::from_mode(0o755)).unwrap();
        assert!(worked && deck.panel_is_on());
    }
}

#[test]
fn a_failed_down_keeps_the_way_back_and_says_so() {
    let (deck, machine) = dark_deck();
    deck.display_broken.store(true, Ordering::Relaxed);
    for attempt in 0..2 {
        assert!(act(&machine, DOWN).is_err(), "attempt {attempt}");
        assert!(deck.has_restore_timer() && deck.pid("deckctl-guard.service").is_some(), "attempt {attempt}");
        assert_eq!(deck.holds(), 0, "the holds end anyway");
    }
    deck.display_broken.store(false, Ordering::Relaxed);
    act(&machine, DOWN).unwrap();
    assert!(deck.panel_is_on() && !deck.has_restore_timer());
}

#[test]
fn a_lost_answer_while_going_dark_keeps_the_timer() {
    let deck = FakeDeck::new();
    let machine = deck.machine();
    deck.display_stuck.store(true, Ordering::Relaxed);
    assert_eq!(act(&machine, Action::Headless).unwrap()["dark"], false);
    assert!(!deck.panel_is_on() && deck.has_restore_timer());
    deck.display_stuck.store(false, Ordering::Relaxed);
    assert!(screen::timed_restore(&machine, 1).unwrap());
    assert!(deck.panel_is_on());
}

#[test]
fn going_dark_again_without_a_new_timer_keeps_the_old_one_valid() {
    let (deck, machine) = dark_deck();
    let generation = state::load(&machine).generation;
    deck.timers_broken.store(true, Ordering::Relaxed);
    assert!(act(&machine, Action::Headless).is_err());
    assert!(screen::timed_restore(&machine, generation).unwrap(), "the first timer must still count");
    assert!(deck.panel_is_on());
}

#[test]
fn a_first_dark_attempt_without_a_timer_changes_nothing() {
    let deck = FakeDeck::new();
    let machine = deck.machine();
    deck.timers_broken.store(true, Ordering::Relaxed);
    assert!(act(&machine, Action::Headless).is_err());
    assert!(deck.panel_is_on());
    assert_eq!(deck.holds(), 0, "nothing needs the Deck awake");
}

#[test]
fn stopping_a_server_ends_its_hold() {
    let deck = FakeDeck::new();
    let machine = deck.machine();
    act(&machine, host()).unwrap();
    act(&machine, Action::Play).unwrap();
    assert_eq!(deck.holds(), 1);
    act(&machine, Action::ServerStop { server: "world".into(), countdown: 0 }).unwrap();
    assert_eq!((deck.pid(WORLD), deck.holds()), (None, 0));
}

#[test]
fn a_reboot_ends_ownership() {
    let deck = FakeDeck::new();
    let machine = deck.machine();
    act(&machine, host()).unwrap();
    state::update(&machine, |s| s.gesture_proven_at = Some(1)).unwrap();
    let generation = state::load(&machine).generation;
    deck.reboot();
    let own = deck.start(WORLD);
    let session = state::load(&machine);
    assert!(!session.dark && session.resources.is_empty());
    assert_eq!((session.generation, session.gesture_proven_at), (generation, Some(1)));
    assert_eq!(act(&machine, host()).unwrap()["reused"], true);
    act(&machine, DOWN).unwrap();
    assert_eq!(deck.pid(WORLD), Some(own), "systemd started it after the reboot, not deckctl");
}

/// Answers status requests with one player, but has no RCON.
fn minecraft_without_rcon() -> u16 {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            std::thread::spawn(move || {
                let packet = |stream: &mut std::net::TcpStream| -> Option<Vec<u8>> {
                    let mut length = [0];
                    stream.read_exact(&mut length).ok()?;
                    let mut body = vec![0; length[0].into()];
                    stream.read_exact(&mut body).ok()?;
                    Some([&length[..], &body].concat())
                };
                let json = br#"{"version":{"name":"x"},"players":{"max":9,"online":1}}"#;
                let (_handshake, _request) = (packet(&mut stream), packet(&mut stream));
                let mut answer = vec![json.len() as u8 + 2, 0, json.len() as u8];
                answer.extend(json);
                let _ = stream.write_all(&answer);
                if let Some(ping) = packet(&mut stream) {
                    let _ = stream.write_all(&ping);
                }
            });
        }
    });
    port
}

#[test]
fn a_world_without_rcon_still_goes_down_with_players_online() {
    let config = Config::parse(&format!(
        "schema = 1\n[host.deck]\nlocal = true\n[server.world]\nkind = \"minecraft-java\"\nhost = \"deck\"\n\
         unit = \"{WORLD}\"\ndirectory = \"/nonexistent\"\ntcp = [{}]\n",
        minecraft_without_rcon()
    ))
    .unwrap();
    let deck = FakeDeck::new();
    let machine = deck.machine();
    actions::perform(&machine, &config, &host(), &mut |_| {}).unwrap();
    let mut messages = Vec::new();
    let down = Action::Down { countdown: 30, include_reused: false };
    actions::perform(&machine, &config, &down, &mut |event| messages.push(event.message)).unwrap();
    assert!(messages.iter().any(|m| m.contains("could not be warned")), "{messages:?}");
    assert_eq!((deck.pid(WORLD), deck.holds()), (None, 0));
    assert!(deck.panel_is_on());
}

#[test]
fn recovery_leaves_a_running_backup_alone() {
    let (deck, machine) = dark_deck();
    let backup = jobs::submit(&machine, "backup-key-0123456789", Action::Backup { server: "world".into() }).unwrap();
    let stuck = jobs::submit(&machine, "headless-key-0123456789", Action::Headless).unwrap();
    actions::recover(&machine).unwrap();
    assert!(deck.pid(&jobs::unit(&backup.id)).is_some(), "it still has to switch saving on again");
    assert!(deck.pid(&jobs::unit(&stuck.id)).is_none());
    assert!(deck.panel_is_on() && !deck.has_restore_timer());
}

#[test]
fn work_is_refused_without_t3_and_leaves_nothing_behind() {
    let deck = FakeDeck::new();
    let machine = deck.machine();
    let config =
        Config::parse("schema = 1\n[host.deck]\nlocal = true\n[agents]\nenvironment = \"Steam Deck\"\n").unwrap();
    assert!(actions::perform(&machine, &config, &Action::Work, &mut |_| {}).is_err());
    assert_eq!((agents::admission(&machine), deck.holds()), (Admission::Disabled, 0));
    assert!(deck.panel_is_on());
}
