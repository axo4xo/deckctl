//! The power button while something keeps the Deck awake, and a Steam that is stuck on black.
use std::time::{Duration, Instant};

use deckctl::modes::{Action, actions, state};
use deckctl::platform::Machine;
use deckctl::power::button::Press;
use deckctl::power::guard::on_power_button;
use deckctl::protocol::Level;
use deckctl::steam::suspend;
use serde_json::Value;

use crate::fake::{FakeDeck, WORLD, config};

const DOWN: Action = Action::Down { countdown: 0, include_reused: false };

fn act(machine: &Machine, action: Action) -> Value {
    actions::perform(machine, &config(), &action, &mut |_| {}).unwrap()
}

fn warnings(machine: &Machine, action: Action) -> String {
    let mut warnings = String::new();
    actions::perform(machine, &config(), &action, &mut |event| {
        if event.level == Level::Warn {
            warnings += &event.message;
        }
    })
    .unwrap();
    warnings
}

fn host() -> Action {
    Action::Host { server: "world".into() }
}

#[test]
fn steam_loses_the_button_exactly_while_the_deck_must_stay_awake() {
    let deck = FakeDeck::new();
    let machine = deck.machine();
    act(&machine, Action::Headless);
    assert!(!deck.steam_gets_the_power_button());
    act(&machine, Action::Play);
    assert!(deck.steam_gets_the_power_button(), "nothing is held, so the button suspends again");

    act(&machine, host());
    act(&machine, Action::Play);
    assert!(!deck.steam_gets_the_power_button(), "the world still needs the Deck awake");
    act(&machine, DOWN);
    assert!(deck.steam_gets_the_power_button());
}

#[test]
fn a_dying_guard_gives_the_button_back() {
    let deck = FakeDeck::new();
    let machine = deck.machine();
    act(&machine, host());
    assert!(!deck.steam_gets_the_power_button());
    machine.check(machine.user_systemctl(["stop", "deckctl-guard.service"])).unwrap();
    assert!(deck.steam_gets_the_power_button());
}

#[test]
fn the_button_switches_only_the_screen() {
    let deck = FakeDeck::new();
    let machine = deck.machine();
    let _listening = deck.buttons();
    act(&machine, host());
    let (world, holds) = (deck.pid(WORLD), deck.holds());
    assert!(!deck.panel_is_on() && deck.has_restore_timer(), "no button has proven itself yet");
    for round in 0..3 {
        on_power_button(&machine, Press::Short).unwrap();
        assert!(deck.panel_is_on() && !deck.has_restore_timer(), "round {round}");
        on_power_button(&machine, Press::Short).unwrap();
        assert!(!deck.panel_is_on(), "round {round}");
        assert!(!deck.has_restore_timer(), "the button is proven, so the screen may stay dark");
        assert_eq!((deck.pid(WORLD), deck.holds()), (world, holds));
    }
    on_power_button(&machine, Press::Long).unwrap();
    assert!(deck.panel_is_on(), "in the dark every press means light");
    on_power_button(&machine, Press::Long).unwrap();
    assert!(
        deck.panel_is_on()
            && deck.calls().iter().any(|c| c.contains("ubuntu12_32/steam -ifrunning steam://longpowerpress"))
    );
}

#[test]
fn a_press_that_steam_answers_is_left_alone() {
    let deck = FakeDeck::new();
    let machine = deck.machine();
    on_power_button(&machine, Press::Short).unwrap();
    assert!(deck.panel_is_on());
    assert_eq!(state::load(&machine).gesture_proven_at, None);
}

#[test]
fn every_way_back_restarts_a_steam_that_is_stuck_on_black() {
    type Way = fn(&Machine);
    let ways: [Way; 3] = [
        |m| assert!(warnings(m, Action::Play).contains("PIN")),
        |m| assert!(actions::recover(m).unwrap().to_string().contains("PIN")),
        |m| on_power_button(m, Press::Short).unwrap(),
    ];
    for (number, way) in ways.into_iter().enumerate() {
        let deck = FakeDeck::new();
        let machine = deck.machine();
        act(&machine, host());
        let (steam, world) = (deck.steam_pid(), deck.pid(WORLD));
        deck.set_panel(true);
        deck.refuse_a_suspend();
        assert!(suspend::is_stuck(&machine));
        way(&machine);
        assert!(deck.steam_pid() != steam && !suspend::is_stuck(&machine), "way {number}");
        assert!(deck.panel_is_on() && deck.pid(WORLD) == world, "way {number}");
    }
}

#[test]
fn a_healthy_steam_and_a_running_game_are_never_restarted() {
    let deck = FakeDeck::new();
    let machine = deck.machine();
    let steam = deck.steam_pid();
    assert!(!suspend::repair(&machine).unwrap());

    deck.refuse_a_suspend();
    deck.write("proc/4242/comm", "reaper\n");
    deck.write("proc/4242/cmdline", "/reaper\0SteamLaunch\0AppId=620\0--\0game\0");
    let warnings = warnings(&machine, Action::Play);
    assert!(warnings.contains("620") && warnings.contains("deckctl recover"), "{warnings}");
    assert_eq!(deck.steam_pid(), steam);
}

#[test]
fn the_recovery_test_accepts_the_power_button_and_cleans_up() {
    let deck = FakeDeck::new();
    let machine = deck.machine();
    let _listening = deck.buttons();
    let test = {
        let machine = machine.clone();
        std::thread::spawn(move || act(&machine, Action::RecoveryTest))
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    while deck.panel_is_on() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!deck.steam_gets_the_power_button(), "Steam would suspend the Deck in the middle of the test");
    on_power_button(&machine, Press::Short).unwrap();
    assert_eq!(test.join().unwrap()["gesture_proven"], true);
    assert_eq!((deck.holds(), deck.pid("deckctl-guard.service")), (0, None));
    assert!(deck.steam_gets_the_power_button() && !deck.has_restore_timer());
}

#[test]
fn a_failed_benchmark_leaves_no_hold_and_no_guard() {
    let deck = FakeDeck::new();
    let machine = deck.machine();
    let missing = Action::Benchmark { project: "missing".into(), seconds: 1, place: None };
    assert!(actions::perform(&machine, &config(), &missing, &mut |_| {}).is_err());
    assert_eq!((deck.holds(), deck.pid("deckctl-guard.service")), (0, None));
    assert!(deck.steam_gets_the_power_button());
}
