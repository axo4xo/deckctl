//! What the launcher shows and does. No terminal and no clock in here, so tests can drive it.
use std::time::{Duration, Instant};

use serde_json::Value;

use super::Input;
use crate::config::Config;
use crate::error::Result;
use crate::modes::{Action, state};
use crate::platform::Machine;
use crate::power::{gesture, holds};
use crate::services::Service;
use crate::telemetry::{self, Tri};

/// Time to change your mind before the screen goes dark.
pub const CANCEL_WINDOW: Duration = Duration::from_secs(10);
const SERVER: &str = "minecraft";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Item {
    Host,
    Work,
    Steam,
    Stop,
    Status,
    Recovery,
    TestGesture,
    Repair,
    Return,
}

pub const MAIN: [Item; 6] = [Item::Host, Item::Work, Item::Steam, Item::Stop, Item::Status, Item::Recovery];
const RECOVERY: [Item; 3] = [Item::TestGesture, Item::Repair, Item::Return];

impl Item {
    pub fn title(self) -> &'static str {
        match self {
            Item::Host => "Host Minecraft",
            Item::Work => "Headless Work",
            Item::Steam => "Return to Steam",
            Item::Stop => "Stop Hosting",
            Item::Status => "Status",
            Item::Recovery => "Recovery",
            Item::TestGesture => "Test the way back",
            Item::Repair => "Repair now",
            Item::Return => "Back",
        }
    }

    /// Says what keeps running, because the screen cannot tell later.
    pub fn explanation(self) -> &'static str {
        match self {
            Item::Host => {
                "Starts the world or reuses it, then turns the screen off. Friends can keep playing and the Deck stays awake."
            }
            Item::Work => {
                "Lets coding agents work and turns the screen off. The Deck stays awake. A running server keeps running."
            }
            Item::Steam => "Shows Gaming Mode again. Servers and agent jobs keep running.",
            Item::Stop => {
                "Warns players for 30 seconds, saves and stops what this session started. The Deck may sleep again."
            }
            Item::Status => "What runs, what keeps the Deck awake and how full the battery is.",
            Item::Recovery => "Prove that the volume buttons bring the screen back, or repair a stuck state.",
            Item::TestGesture => {
                "The screen goes dark for 30 seconds. Hold both volume buttons to bring it back. Do this once before you rely on it."
            }
            Item::Repair => "Turns the screen on, ends stuck operations and clears old timers. Servers keep running.",
            Item::Return => "Back to the main menu.",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum View {
    List {
        items: &'static [Item],
        selected: usize,
    },
    /// Everything before the dark moment is done. Waits, then submits.
    Countdown {
        title: &'static str,
        action: Action,
        ends: Instant,
    },
    Confirm {
        title: &'static str,
        text: String,
        action: Action,
    },
    Working {
        title: &'static str,
        lines: Vec<String>,
        next: Next,
    },
    Text {
        title: String,
        lines: Vec<String>,
    },
}

/// What follows a job that succeeded.
#[derive(Debug, Clone, PartialEq)]
pub enum Next {
    Countdown(Action),
    Quit,
    ShowResult,
}

pub enum Message {
    Input(Input),
    Status(Summary),
    Progress(String),
    Finished(Result<Value>),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    None,
    Quit,
    /// Hand over to systemd and close.
    Submit(Action),
    /// Hand over to systemd and watch.
    Follow(Action),
    CheckWork,
    Recover,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Summary {
    pub power: String,
    pub headline: String,
    pub details: Vec<String>,
    pub players: Option<u32>,
}

pub struct Menu {
    pub view: View,
    pub summary: Summary,
}

impl Default for Menu {
    fn default() -> Self {
        Self { view: View::List { items: &MAIN, selected: 0 }, summary: Summary::default() }
    }
}

impl Menu {
    fn home(&mut self) -> Effect {
        self.view = View::List { items: &MAIN, selected: 0 };
        Effect::None
    }

    pub fn tick(&mut self, now: Instant) -> Effect {
        match &self.view {
            View::Countdown { action, ends, .. } if now >= *ends => Effect::Submit(action.clone()),
            _ => Effect::None,
        }
    }

    pub fn handle(&mut self, message: Message, now: Instant) -> Effect {
        match message {
            Message::Status(summary) => self.summary = summary,
            Message::Progress(line) => {
                if let View::Working { lines, .. } = &mut self.view {
                    lines.push(line);
                }
            }
            Message::Finished(result) => return self.finished(result, now),
            Message::Input(input) => return self.input(input),
        }
        self.tick(now)
    }

    fn input(&mut self, input: Input) -> Effect {
        match (&mut self.view, input) {
            (View::List { items, selected }, Input::Up) => {
                *selected = (*selected + items.len() - 1) % items.len();
                Effect::None
            }
            (View::List { items, selected }, Input::Down) => {
                *selected = (*selected + 1) % items.len();
                Effect::None
            }
            (View::List { items, selected }, Input::Accept) => {
                let item = items[*selected];
                self.choose(item)
            }
            (View::List { items, .. }, Input::Back) if items.len() == MAIN.len() => Effect::Quit,
            (View::Confirm { title, action, .. }, Input::Accept) => {
                let (title, action) = (*title, action.clone());
                self.work(title, Next::ShowResult);
                Effect::Follow(action)
            }
            // The job belongs to systemd. Leaving only stops watching.
            (View::Working { .. }, Input::Back) => Effect::Quit,
            (View::Working { .. }, _) | (View::Confirm { .. }, Input::Up | Input::Down) => Effect::None,
            // A second press of A must not skip the window by accident.
            (View::Countdown { .. }, Input::Up | Input::Down | Input::Accept) => Effect::None,
            _ => self.home(),
        }
    }

    fn work(&mut self, title: &'static str, next: Next) {
        self.view = View::Working { title, lines: Vec::new(), next };
    }

    fn choose(&mut self, item: Item) -> Effect {
        match item {
            Item::Host => {
                // The world comes first, so a failure shows up while the screen is still on.
                self.work("Starting Minecraft", Next::Countdown(Action::Host { server: SERVER.into() }));
                return Effect::Follow(Action::ServerStart { server: SERVER.into() });
            }
            Item::Work => {
                self.work("Checking agents", Next::Countdown(Action::Work));
                return Effect::CheckWork;
            }
            Item::Steam => {
                self.work("Returning to Steam", Next::Quit);
                return Effect::Follow(Action::Play);
            }
            Item::Stop => {
                let text = match self.summary.players {
                    Some(0) => "Nobody is playing right now.".to_string(),
                    Some(1) => "One player is online and gets a 30 second warning.".into(),
                    Some(n) => format!("{n} players are online and get a 30 second warning."),
                    None => "No running world answers right now.".into(),
                };
                let action = Action::Down { countdown: 30, include_reused: false };
                self.view = View::Confirm { title: "Stop hosting?", text, action };
            }
            Item::Status => {
                self.view = View::Text { title: "Status".into(), lines: self.summary.details.clone() };
            }
            Item::Recovery => self.view = View::List { items: &RECOVERY, selected: 0 },
            Item::TestGesture => {
                self.work("Hold Volume Up and Volume Down", Next::ShowResult);
                return Effect::Follow(Action::RecoveryTest);
            }
            Item::Repair => {
                self.work("Repairing", Next::ShowResult);
                return Effect::Recover;
            }
            Item::Return => return self.home(),
        }
        Effect::None
    }

    fn finished(&mut self, result: Result<Value>, now: Instant) -> Effect {
        let View::Working { title, lines, next } = &mut self.view else { return Effect::None };
        match (result, next) {
            (Ok(_), Next::Quit) => return Effect::Quit,
            (Ok(_), Next::Countdown(action)) => {
                let title = if matches!(action, Action::Work) { "Going dark for work" } else { "Going dark" };
                self.view = View::Countdown { title, action: action.clone(), ends: now + CANCEL_WINDOW };
            }
            (Ok(_), Next::ShowResult) => {
                let mut lines = std::mem::take(lines);
                if lines.is_empty() {
                    lines.push("Done.".into());
                }
                self.view = View::Text { title: format!("{title}: done"), lines };
            }
            (Err(error), _) => {
                let mut lines = vec![error.message];
                lines.extend(error.hint);
                self.view = View::Text { title: "That did not work".into(), lines };
            }
        }
        Effect::None
    }
}

pub fn way_back() -> String {
    format!("To bring the screen back, {}.", gesture::DESCRIPTION)
}

/// Read by a background thread, because a server may take a moment to answer.
pub fn summary(machine: &Machine, config: &Config) -> Summary {
    let snapshot = telemetry::gather(machine);
    let mut summary = Summary {
        power: format!(
            "{}, battery {}",
            match snapshot.power.ac {
                Tri::Yes => "plugged in",
                Tri::No => "on battery",
                Tri::Unknown => "power unknown",
            },
            snapshot.power.battery_percent.value.map_or("unknown".into(), |p| format!("{p:.0} %"))
        ),
        ..Summary::default()
    };
    for (name, server) in &config.server {
        let service = Service::new(machine, name, server);
        let label = name[..1].to_uppercase() + &name[1..];
        if !service.is_active() {
            summary.details.push(format!("{label}: stopped"));
            continue;
        }
        let line = match service.players() {
            Ok(players) => {
                summary.players = Some(players.online);
                format!("{label}: running, {} of {} players", players.online, players.max)
            }
            Err(_) => format!("{label}: running"),
        };
        if summary.headline.is_empty() {
            summary.headline.clone_from(&line);
        }
        summary.details.push(line);
    }
    if summary.headline.is_empty() {
        summary.headline = "No server is running".into();
    }
    let holds = holds::ours(machine);
    match holds.is_empty() {
        true => summary.details.push("Sleep: allowed".into()),
        false => summary.details.extend(holds.iter().map(|h| format!("Stays awake for: {}", h.why))),
    }
    summary.details.push(format!("Power: {}", summary.power));
    if let Some(free) = snapshot.memory.available.value {
        summary.details.push(format!("Free memory: {:.1} GiB", free / 1024.0));
    }
    let proven = state::load(machine).gesture_proven_at.is_some();
    summary.details.push(if proven {
        "Volume button gesture: proven".into()
    } else {
        "Volume button gesture: never tested, see Recovery".into()
    });
    summary
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::Error;

    fn press(menu: &mut Menu, inputs: &[Input], now: Instant) -> Effect {
        inputs.iter().map(|i| menu.handle(Message::Input(*i), now)).last().unwrap_or(Effect::None)
    }

    #[test]
    fn hosting_goes_dark_only_after_a_healthy_start_and_the_full_window() {
        let now = Instant::now();
        let mut menu = Menu::default();
        assert_eq!(
            press(&mut menu, &[Input::Accept], now),
            Effect::Follow(Action::ServerStart { server: SERVER.into() })
        );
        assert_eq!(menu.handle(Message::Finished(Ok(Value::Null)), now), Effect::None);
        assert!(matches!(menu.view, View::Countdown { .. }));
        assert_eq!(menu.tick(now + CANCEL_WINDOW / 2), Effect::None);
        assert_eq!(menu.tick(now + CANCEL_WINDOW), Effect::Submit(Action::Host { server: SERVER.into() }));
    }

    #[test]
    fn back_cancels_the_countdown() {
        let now = Instant::now();
        let mut menu = Menu::default();
        press(&mut menu, &[Input::Accept], now);
        menu.handle(Message::Finished(Ok(Value::Null)), now);
        assert_eq!(press(&mut menu, &[Input::Back], now), Effect::None);
        assert_eq!(menu.tick(now + CANCEL_WINDOW * 2), Effect::None);
        assert_eq!(menu.view, Menu::default().view);
    }

    #[test]
    fn a_failed_start_keeps_the_screen_on_and_says_why() {
        let now = Instant::now();
        let mut menu = Menu::default();
        press(&mut menu, &[Input::Accept], now);
        menu.handle(Message::Finished(Err(Error::refused("minecraft needs AC power"))), now);
        let View::Text { lines, .. } = &menu.view else { panic!("{:?}", menu.view) };
        assert_eq!(lines[0], "minecraft needs AC power");
        assert_eq!(menu.tick(now + CANCEL_WINDOW * 2), Effect::None);
    }

    #[test]
    fn stopping_needs_a_confirmation() {
        let now = Instant::now();
        let mut menu = Menu::default();
        let to_stop = [Input::Down, Input::Down, Input::Down, Input::Accept];
        assert_eq!(press(&mut menu, &to_stop, now), Effect::None);
        assert_eq!(press(&mut menu, &[Input::Back], now), Effect::None);
        press(&mut menu, &to_stop, now);
        let effect = press(&mut menu, &[Input::Accept], now);
        assert_eq!(effect, Effect::Follow(Action::Down { countdown: 30, include_reused: false }));
    }

    #[test]
    fn every_input_is_safe_in_every_view() {
        let now = Instant::now();
        let all = [Input::Up, Input::Down, Input::Accept, Input::Back];
        for start in 0..MAIN.len() {
            for path in 0..256_usize {
                let mut menu = Menu::default();
                press(&mut menu, &vec![Input::Down; start], now);
                for step in 0..4 {
                    press(&mut menu, &[all[(path >> (2 * step)) & 3]], now);
                }
            }
        }
    }
}
