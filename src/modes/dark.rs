//! Going dark, for the presets and for the power button.
use std::time::Duration;

use serde_json::{Value, json};

use super::screen;
use super::state::{self, Intent};
use crate::error::Result;
use crate::platform::Machine;
use crate::power::{button, gesture, guard};
use crate::protocol::{Event, Level};
use crate::telemetry::SessionKind;
use crate::transport::OnEvent;

/// Safety net while a dark transition is not confirmed yet.
const UNCONFIRMED: Duration = Duration::from_secs(45);
/// How long the screen may stay dark before a button has been proven once.
const UNPROVEN: Duration = Duration::from_secs(20 * 60);

/// Guard and a timed way back first. The panel goes dark last. The button press of somebody at the
/// Deck passes no intent, because it changes only the screen.
pub fn go_dark(machine: &Machine, intent: Option<Intent>, session: SessionKind, report: OnEvent) -> Result<Value> {
    let mut say = |level, message: String| report(Event::new(level, message));
    guard::start(machine)?;
    if let Err(error) = button::settle(machine) {
        say(Level::Warn, format!("the power button still goes to Steam: {}", error.message));
    }
    let generation = screen::claim_with_timer(machine, UNCONFIRMED)?;
    if let Some(intent) = intent {
        state::update(machine, |s| s.intent = intent)?;
    }
    say(Level::Info, "switching every display off".into());
    if let Err(error) = screen::darken(machine, session, generation) {
        // The switch may have worked and only its answer got lost, so ask for light again.
        if state::load(machine).generation == generation
            && let Err(error) = screen::light(machine)
        {
            say(Level::Warn, format!("the display does not react, the Deck tries again on its own: {}", error.message));
        }
        say(Level::Warn, format!("not dark: {}", error.message));
        return Ok(json!({ "dark": false, "degraded": error.message }));
    }
    let gesture_ready = guard::hears_buttons(machine);
    let proven = state::load(machine).gesture_proven_at.is_some() && gesture_ready;
    let timed_restore = if proven {
        screen::disarm_restore(machine, generation);
        say(Level::Info, format!("displays are off. To bring them back, {}", gesture::DESCRIPTION));
        None
    } else if let Err(error) = screen::extend_restore(machine, generation, UNPROVEN) {
        say(
            Level::Warn,
            format!(
                "the screen comes back in {} seconds, no longer timer could be set: {}",
                UNCONFIRMED.as_secs(),
                error.message
            ),
        );
        Some(UNCONFIRMED.as_secs())
    } else {
        let reason = if gesture_ready {
            "because no button has brought the screen back yet. Press the power button once to prove that it works"
        } else {
            "because the buttons are not readable"
        };
        say(Level::Warn, format!("displays are off for {} minutes only, {reason}", UNPROVEN.as_secs() / 60));
        Some(UNPROVEN.as_secs())
    };
    Ok(json!({
        "dark": true,
        "generation": generation,
        "gesture_ready": gesture_ready,
        "timed_restore_seconds": timed_restore,
    }))
}
