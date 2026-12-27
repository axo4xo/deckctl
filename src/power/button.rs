//! The power button. In Gaming Mode a SteamOS service hands every press to Steam, which goes black
//! and asks for a suspend. If a sleep hold refuses that, Steam stays black. So while something keeps
//! the Deck awake, that service pauses and the guard answers the button itself.
use std::time::{Duration, Instant};

use super::gesture::Key;
use super::{guard, holds};
use crate::error::Result;
use crate::modes::state;
use crate::platform::Machine;
use crate::telemetry::{self, SessionKind};

/// Starts with every Gaming Mode session, so starting it again is always the normal state.
pub const STEAM_LISTENER: &str = "steamos-powerbuttond.service";
const POWER: u16 = 116;
const LONG: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Press {
    Short,
    Long,
}

/// Pure press logic, so tests can drive it with their own clock.
#[derive(Debug, Default)]
pub struct Button {
    down_since: Option<Instant>,
}

impl Button {
    pub fn observe(&mut self, key: Key, at: Instant) -> Option<Press> {
        if key.code != POWER {
            return None;
        }
        if key.pressed {
            self.down_since.get_or_insert(at);
            return None;
        }
        let since = self.down_since.take()?;
        Some(if at.duration_since(since) >= LONG { Press::Long } else { Press::Short })
    }

    /// Reports a long press while the button is still down. Its release then counts for nothing.
    pub fn held(&mut self, now: Instant) -> Option<Press> {
        self.down_since.take_if(|since| now.duration_since(*since) >= LONG).map(|_| Press::Long)
    }
}

fn steam_listens(machine: &Machine) -> bool {
    machine.run(machine.user_systemctl(["is-active", "--quiet", STEAM_LISTENER])).is_ok_and(|o| o.ok())
}

/// True if a press reaches only the guard.
pub fn is_ours(machine: &Machine) -> bool {
    telemetry::session(machine) == SessionKind::Gamescope
        && !steam_listens(machine)
        && !holds::blocking_sleep(machine).is_empty()
}

/// Gives the button to the guard while something blocks sleep, and back to Steam otherwise.
pub fn settle(machine: &Machine) -> Result<()> {
    if telemetry::session(machine) != SessionKind::Gamescope {
        return Ok(());
    }
    let _lock = state::lock(machine, "power-button")?;
    let wanted = guard::is_active(machine) && !holds::blocking_sleep(machine).is_empty();
    if wanted == steam_listens(machine) {
        let verb = if wanted { "stop" } else { "start" };
        machine.check(machine.user_systemctl([verb, STEAM_LISTENER]))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOWN: Key = Key { code: POWER, pressed: true };
    const UP: Key = Key { code: POWER, pressed: false };

    #[test]
    fn every_press_counts_once() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut button = Button::default();
        assert_eq!(button.observe(DOWN, at(0)), None);
        assert_eq!(button.held(at(300)), None);
        assert_eq!(button.observe(UP, at(400)), Some(Press::Short));
        assert_eq!(button.observe(UP, at(500)), None, "a release without a press");

        button.observe(DOWN, at(1000));
        assert_eq!(button.held(at(2000)), Some(Press::Long));
        assert_eq!(button.held(at(3000)), None);
        assert_eq!(button.observe(UP, at(9000)), None, "already reported while it was down");

        button.observe(DOWN, at(10_000));
        assert_eq!(button.observe(UP, at(12_000)), Some(Press::Long), "nobody looked in between");
    }

    #[test]
    fn volume_buttons_are_not_a_power_press() {
        let now = Instant::now();
        let mut button = Button::default();
        for pressed in [true, false] {
            assert_eq!(button.observe(Key { code: 115, pressed }, now), None);
        }
        assert_eq!(button.held(now + Duration::from_secs(5)), None);
    }
}
