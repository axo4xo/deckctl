//! What the Deck does on its own when power or the gateway disappears.
use deckctl::agents::{self, Admission};
use deckctl::config::Config;
use deckctl::modes::{Action, actions, jobs, state};
use deckctl::power::guard::{PowerStep, on_power};
use deckctl::protocol::Level;
use deckctl::telemetry;

use crate::fake::{FakeDeck, WORLD, config};

#[test]
fn a_dying_battery_saves_and_stops_the_owned_world() {
    let deck = FakeDeck::new();
    let machine = deck.machine();
    actions::perform(&machine, &config(), &Action::Host { server: "world".into() }, &mut |_| {}).unwrap();
    agents::set_admission(&machine, Admission::Enabled).unwrap();
    deck.write("sys/class/power_supply/ACAD/online", "0");
    let snapshot = telemetry::gather(&machine);

    on_power(&machine, PowerStep::Drain, &snapshot).unwrap();
    assert_eq!(agents::admission(&machine), Admission::Draining);
    assert!(deck.pid(WORLD).is_some(), "unplugging alone must not end the world");

    on_power(&machine, PowerStep::Shutdown, &snapshot).unwrap();
    let job = jobs::list(&machine).remove(0);
    assert_eq!(job.action, Action::Down { countdown: 0, include_reused: false });
    assert!(deck.pid(&format!("deckctl-job-{}.service", job.id)).is_some(), "the job must outlive the guard");
    // The fake systemd only records the job, so run its body here.
    jobs::execute(&machine, &job.id, &config()).unwrap();
    assert_eq!((deck.pid(WORLD), deck.holds()), (None, 0), "SteamOS may now protect the battery");
    assert!(deck.panel_is_on());
}

#[test]
fn a_lost_gateway_does_not_block_down() {
    let deck = FakeDeck::new();
    let machine = deck.machine();
    actions::perform(&machine, &config(), &Action::Host { server: "world".into() }, &mut |_| {}).unwrap();
    state::update(&machine, |s| s.track(state::ResourceKind::Route, "world", false)).unwrap();
    let lost = Config::parse(
        "schema = 1\n[host.deck]\nlocal = true\ngateway = \"deckctl-gw@gateway.invalid\"\n\
         [server.world]\nkind = \"command\"\nhost = \"deck\"\nunit = \"world.service\"\ntcp = [25565]\npublic = true\n",
    )
    .unwrap();
    let mut warnings = Vec::new();
    let down = Action::Down { countdown: 0, include_reused: false };
    actions::perform(&machine, &lost, &down, &mut |event| {
        if event.level == Level::Warn {
            warnings.push(event.message);
        }
    })
    .unwrap();
    assert!(warnings.iter().any(|w| w.contains("lease ends")), "{warnings:?}");
    assert_eq!((deck.pid(WORLD), deck.holds()), (None, 0));
    assert!(state::load(&machine).resources.is_empty(), "the guard must not renew a route after down");
}
