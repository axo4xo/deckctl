//! Keyboard and controller, reduced to four inputs.
use std::collections::BTreeSet;
use std::fs::File;
use std::io::Read;
use std::path::PathBuf;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crossterm::event::{Event, KeyCode, KeyEventKind};

use super::menu::Message;
use crate::platform::{Machine, name, read_trimmed};
use crate::power::gesture::{EVENT_SIZE, RawEvent};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Input {
    Up,
    Down,
    Accept,
    Back,
}

pub fn keyboard(sender: Sender<Message>) {
    std::thread::spawn(move || {
        while let Ok(event) = crossterm::event::read() {
            let Event::Key(key) = event else { continue };
            let input = match key.code {
                KeyCode::Up | KeyCode::Char('k') => Input::Up,
                KeyCode::Down | KeyCode::Char('j') | KeyCode::Tab => Input::Down,
                KeyCode::Enter | KeyCode::Char(' ') => Input::Accept,
                KeyCode::Esc | KeyCode::Backspace | KeyCode::Char('q') => Input::Back,
                _ => continue,
            };
            if key.kind != KeyEventKind::Release && sender.send(Message::Input(input)).is_err() {
                return;
            }
        }
    });
}

/// Steam hides the built-in controller and offers a virtual Xbox pad, which can appear late.
pub fn gamepads(machine: Machine, sender: Sender<Message>) {
    std::thread::spawn(move || {
        // Steam recreates its pads all the time and the kernel reuses their numbers,
        // so a device counts as open only while its listener lives.
        let open = Arc::new(Mutex::new(BTreeSet::new()));
        loop {
            for path in pads(&machine) {
                if open.lock().is_ok_and(|open| open.contains(&path)) {
                    continue;
                }
                let Ok(file) = File::open(&path) else { continue };
                let (sender, open) = (sender.clone(), open.clone());
                let _ = open.lock().map(|mut open| open.insert(path.clone()));
                std::thread::spawn(move || {
                    listen(file, &sender);
                    let _ = open.lock().map(|mut open| open.remove(&path));
                });
            }
            std::thread::sleep(Duration::from_secs(1));
        }
    });
}

/// Only the numbered pads that Steam makes. It forwards real controllers through them, so reading
/// those as well would count every press twice. Without Steam, the Deck's buttons act as a keyboard.
fn is_steam_pad(label: &str) -> bool {
    label
        .strip_prefix("Microsoft X-Box 360 pad ")
        .is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
}

fn pads(machine: &Machine) -> Vec<PathBuf> {
    let devices = machine.list("/sys/class/input").into_iter().filter(|dir| name(dir).starts_with("event"));
    devices
        .filter(|dir| read_trimmed(&dir.join("device/name")).is_some_and(|label| is_steam_pad(&label)))
        .map(|dir| machine.path(&format!("/dev/input/{}", name(&dir))))
        .collect()
}

fn listen(mut file: File, sender: &Sender<Message>) {
    let mut bytes = [0; EVENT_SIZE];
    let mut stick = Stick::default();
    while file.read_exact(&mut bytes).is_ok() {
        if let Some(input) = stick.translate(RawEvent::parse(&bytes))
            && sender.send(Message::Input(input)).is_err()
        {
            return;
        }
    }
}

/// Turns the analog stick into single steps.
#[derive(Default)]
struct Stick {
    tilted: bool,
}

impl Stick {
    fn translate(&mut self, event: RawEvent) -> Option<Input> {
        const KEY: u16 = 1;
        const AXIS: u16 = 3;
        const STICK_ON: i32 = 20_000;
        const STICK_OFF: i32 = 10_000;
        match (event.kind, event.code, event.value) {
            (KEY, 304, 1) => Some(Input::Accept),
            (KEY, 305, 1) => Some(Input::Back),
            (KEY, 544, 1) | (AXIS, 17, -1) => Some(Input::Up),
            (KEY, 545, 1) | (AXIS, 17, 1) => Some(Input::Down),
            (AXIS, 1, value) if value.abs() < STICK_OFF => {
                self.tilted = false;
                None
            }
            (AXIS, 1, value) if value.abs() > STICK_ON && !self.tilted => {
                self.tilted = true;
                Some(if value < 0 { Input::Up } else { Input::Down })
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_steams_own_pads_are_read() {
        assert!(is_steam_pad("Microsoft X-Box 360 pad 0"));
        for other in ["Microsoft X-Box 360 pad", "Steam Deck", "Microsoft X-Box 360 pad x", "Wireless Controller"] {
            assert!(!is_steam_pad(other), "{other}");
        }
    }

    #[test]
    fn controller_events() {
        let mut stick = Stick::default();
        let mut feed = |kind, code, value| stick.translate(RawEvent { kind, code, value });
        assert_eq!(feed(1, 304, 1), Some(Input::Accept));
        assert_eq!(feed(1, 304, 0), None);
        assert_eq!(feed(3, 17, -1), Some(Input::Up));
        assert_eq!(feed(3, 17, 0), None);
        assert_eq!(feed(3, 1, 32_000), Some(Input::Down));
        assert_eq!(feed(3, 1, 31_000), None, "holding the stick is one step");
        assert_eq!(feed(3, 1, 15_000), None);
        assert_eq!(feed(3, 1, 0), None);
        assert_eq!(feed(3, 1, -32_000), Some(Input::Up));
    }
}
