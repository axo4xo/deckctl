//! The local way back that always works: hold both volume buttons. Works in the dark, in both sessions, without
//! a network, Steam or root. The seated user may read that keyboard device.
use std::fs::File;
use std::io::Read;
use std::path::PathBuf;
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use crate::platform::{Machine, name, read_trimmed};

pub const HOLD: Duration = Duration::from_millis(1500);
pub const DESCRIPTION: &str = "press the power button, or hold Volume Up and Volume Down together for two seconds";

const EV_KEY: u16 = 1;
const VOLUME_DOWN: u16 = 114;
const VOLUME_UP: u16 = 115;
/// `struct input_event` on 64-bit Linux: a 16-byte timestamp, type, code, value.
pub const EVENT_SIZE: usize = 24;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RawEvent {
    pub kind: u16,
    pub code: u16,
    pub value: i32,
}

impl RawEvent {
    pub fn parse(event: &[u8; EVENT_SIZE]) -> Self {
        Self {
            kind: u16::from_ne_bytes([event[16], event[17]]),
            code: u16::from_ne_bytes([event[18], event[19]]),
            value: i32::from_ne_bytes([event[20], event[21], event[22], event[23]]),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Key {
    pub code: u16,
    pub pressed: bool,
}

pub fn parse(event: &[u8; EVENT_SIZE]) -> Option<Key> {
    let RawEvent { kind, code, value } = RawEvent::parse(event);
    // Value 2 is auto-repeat of a key that is already down.
    (kind == EV_KEY && value != 2).then_some(Key { code, pressed: value == 1 })
}

/// Pure chord logic, so tests can drive it with their own clock.
#[derive(Debug, Default)]
pub struct Chord {
    down: bool,
    up: bool,
    both_since: Option<Instant>,
    fired: bool,
}

impl Chord {
    pub fn feed(&mut self, key: Key, now: Instant) {
        match key.code {
            VOLUME_DOWN => self.down = key.pressed,
            VOLUME_UP => self.up = key.pressed,
            _ => return,
        }
        if self.down && self.up {
            self.both_since.get_or_insert(now);
        } else {
            self.both_since = None;
            self.fired = false;
        }
    }

    /// Takes a key that may have waited in a queue. A hold that ended meanwhile still counts.
    pub fn observe(&mut self, key: Key, at: Instant) -> bool {
        let completed = self.completed(at);
        self.feed(key, at);
        completed
    }

    /// True once per hold.
    pub fn completed(&mut self, now: Instant) -> bool {
        let held = self.both_since.is_some_and(|since| now.duration_since(since) >= HOLD);
        let fire = held && !self.fired;
        self.fired |= held;
        fire
    }
}

/// The keyboard device that carries the volume buttons and the power button, if this user may read it.
pub fn device(machine: &Machine) -> Option<PathBuf> {
    machine.list("/sys/class/input").into_iter().find_map(|dir| {
        let event = name(&dir);
        if !event.starts_with("event") {
            return None;
        }
        let label = read_trimmed(&dir.join("device/name"))?;
        let path = machine.path(&format!("/dev/input/{event}"));
        (label == "AT Translated Set 2 keyboard" && File::open(&path).is_ok()).then_some(path)
    })
}

/// Forwards key events until the device or the receiver goes away. The time is taken here, so a
/// receiver that is busy for a moment still sees how long the buttons were held.
pub fn listen(path: PathBuf, sender: &Sender<(Key, Instant)>) -> std::io::Result<()> {
    let mut file = File::open(path)?;
    let mut event = [0; EVENT_SIZE];
    loop {
        file.read_exact(&mut event)?;
        if let Some(key) = parse(&event)
            && sender.send((key, Instant::now())).is_err()
        {
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const UP: Key = Key { code: VOLUME_UP, pressed: true };
    const DOWN: Key = Key { code: VOLUME_DOWN, pressed: true };

    #[test]
    fn needs_both_buttons_for_the_full_time_and_fires_once() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut chord = Chord::default();
        chord.feed(UP, at(0));
        assert!(!chord.completed(at(5000)));
        chord.feed(DOWN, at(5000));
        assert!(!chord.completed(at(6400)));
        assert!(chord.completed(at(6500)));
        assert!(!chord.completed(at(9000)));
        chord.feed(Key { pressed: false, ..UP }, at(9100));
        chord.feed(UP, at(9200));
        assert!(!chord.completed(at(9300)));
        assert!(chord.completed(at(10_700)));
    }

    #[test]
    fn a_hold_that_waited_in_the_queue_still_counts() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut chord = Chord::default();
        assert!(!chord.observe(UP, at(0)));
        assert!(!chord.observe(DOWN, at(10)));
        assert!(chord.observe(Key { pressed: false, ..UP }, at(2000)), "released before anyone looked");
        assert!(!chord.completed(at(9000)));
    }

    #[test]
    fn other_keys_and_repeats_are_ignored() {
        let mut raw = [0u8; EVENT_SIZE];
        raw[16..18].copy_from_slice(&EV_KEY.to_ne_bytes());
        raw[18..20].copy_from_slice(&VOLUME_UP.to_ne_bytes());
        raw[20..24].copy_from_slice(&2i32.to_ne_bytes());
        assert_eq!(parse(&raw), None);
        raw[20..24].copy_from_slice(&1i32.to_ne_bytes());
        assert_eq!(parse(&raw), Some(UP));
        raw[16] = 0;
        assert_eq!(parse(&raw), None);
    }
}
