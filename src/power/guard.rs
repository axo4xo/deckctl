//! One small unit per active session. It watches the buttons and the power supply on the Deck
//! itself, so neither depends on the Mac or the network.
use std::sync::mpsc;
use std::time::{Duration, Instant};

use super::{gesture, holds};
use crate::agents::{self, Admission};
use crate::config::Config;
use crate::error::{Error, Result};
use crate::gateway;
use crate::modes::state::{self, Intent, ResourceKind};
use crate::modes::{jobs, screen};
use crate::platform::{Cmd, Machine};
use crate::services::Service;
use crate::store;
use crate::telemetry::{self, Snapshot, Tri};

pub const UNIT: &str = "deckctl-guard.service";
const MEDIA_HOLD: &str = "media";
const POWER_POLL: Duration = Duration::from_secs(5);
/// Swapping a cable must not end a session.
const SWAP_GRACE: Duration = Duration::from_secs(60);
/// Well below the shortest lease a gateway may use by default (120 s).
const ROUTE_RENEWAL: Duration = Duration::from_secs(35);
const CRITICAL_PERCENT: f64 = 12.0;
/// Held as a lock by the thread that reads the buttons.
const LISTENING: &str = "listening";
/// A dark screen without working buttons is brought back after this time.
const DEAF_LIMIT: Duration = Duration::from_secs(30);

pub fn start(machine: &Machine) -> Result<()> {
    if is_active(machine) {
        return Ok(());
    }
    let exe = screen::helper()?;
    let unit = format!("--unit={UNIT}");
    let args = [
        "--user",
        "--quiet",
        "--collect",
        &unit,
        "--description=deckctl local recovery and power guard",
        "--property=Restart=on-failure",
        "--property=RestartSec=1",
        &exe,
        "internal",
        "guard",
    ];
    machine.check(Cmd::new("systemd-run", args)).map(drop)
}

pub fn stop(machine: &Machine) -> Result<()> {
    if is_active(machine) {
        machine.check(machine.user_systemctl(["stop", UNIT]))?;
    }
    Ok(())
}

pub fn is_active(machine: &Machine) -> bool {
    machine.run(machine.user_systemctl(["is-active", "--quiet", UNIT])).is_ok_and(|o| o.ok())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerStep {
    None,
    /// Unplugged for longer than a cable swap: stop taking work.
    Drain,
    /// Save, stop owned services and let SteamOS protect the battery.
    Shutdown,
}

/// Decides once per state change. Pure, so tests can simulate a dying battery.
#[derive(Debug, Default)]
pub struct PowerPolicy {
    unplugged_since: Option<Instant>,
    drained: bool,
    shut_down: bool,
}

impl PowerPolicy {
    pub fn step(&mut self, ac: Tri, percent: Option<f64>, now: Instant) -> PowerStep {
        if ac != Tri::No {
            *self = Self::default();
            return PowerStep::None;
        }
        let since = *self.unplugged_since.get_or_insert(now);
        if percent.is_some_and(|p| p <= CRITICAL_PERCENT) && !self.shut_down {
            self.shut_down = true;
            return PowerStep::Shutdown;
        }
        if now.duration_since(since) >= SWAP_GRACE && !self.drained {
            self.drained = true;
            return PowerStep::Drain;
        }
        PowerStep::None
    }
}

/// True while the guard really reads the buttons. The lock ends with the process that holds it.
pub fn hears_buttons(machine: &Machine) -> bool {
    if gesture::device(machine).is_none() {
        return false;
    }
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let lock = state::lock_file(machine, LISTENING);
        if lock.is_ok_and(|file| matches!(file.try_lock(), Err(std::fs::TryLockError::WouldBlock))) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Body of the guard unit. Everything slow has its own thread, so nothing delays the buttons.
pub fn run(machine: &Machine) -> Result<()> {
    let (sender, keys) = mpsc::channel();
    let background = |work: Box<dyn FnOnce(&Machine) + Send>| {
        let machine = machine.clone();
        std::thread::spawn(move || work(&machine));
    };
    background(Box::new(move |machine| keep_listening(machine, &sender)));
    background(Box::new(watch_power));
    background(Box::new(|machine| {
        loop {
            renew_routes(machine);
            std::thread::sleep(ROUTE_RENEWAL);
        }
    }));
    let mut chord = gesture::Chord::default();
    loop {
        let mut held = false;
        if let Ok((key, at)) = keys.recv_timeout(Duration::from_millis(250)) {
            held |= chord.observe(key, at);
            for (key, at) in keys.try_iter() {
                held |= chord.observe(key, at);
            }
        }
        if chord.completed(Instant::now()) || held {
            eprintln!("volume buttons held, restoring the screen");
            if let Err(error) = on_gesture(machine) {
                eprintln!("restore failed: {error}");
            }
        }
    }
}

/// Finds the buttons again after a session change or a lost device. A dark screen whose buttons
/// stay gone is switched on, because `headless` may have relied on them.
fn keep_listening(machine: &Machine, sender: &mpsc::Sender<(gesture::Key, Instant)>) {
    let mut lost: Option<Instant> = None;
    loop {
        if let Some(path) = gesture::device(machine) {
            let _listening = state::lock(machine, LISTENING);
            eprintln!("listening to the volume buttons");
            if let Err(error) = gesture::listen(path, sender) {
                eprintln!("lost the volume buttons: {error}");
            }
            lost = Some(Instant::now());
        }
        if lost.is_some_and(|since| since.elapsed() >= DEAF_LIMIT) && state::load(machine).dark {
            eprintln!("the volume buttons did not come back, restoring the screen");
            match screen::light(machine) {
                Ok(_) => lost = None,
                Err(error) => eprintln!("restore failed: {error}"),
            }
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

fn watch_power(machine: &Machine) {
    let mut policy = PowerPolicy::default();
    loop {
        let snapshot = telemetry::gather(machine);
        let step = policy.step(snapshot.power.ac, snapshot.power.battery_percent.value, Instant::now());
        if let Err(error) = on_power(machine, step, &snapshot).and_then(|()| on_media(machine)) {
            eprintln!("guard: {error}");
        }
        std::thread::sleep(POWER_POLL);
    }
}

/// Extends the public route of every healthy server. An unhealthy one loses it when the lease ends.
fn renew_routes(machine: &Machine) {
    let config = Config::load_default().unwrap_or_default();
    for route in state::load(machine).resources.iter().filter(|r| r.kind == ResourceKind::Route) {
        let Ok(_lock) = state::lock(machine, gateway::LOCK) else { continue };
        // `net hide` may have closed it since the list was read.
        if !state::load(machine).uses(ResourceKind::Route, &route.name) {
            continue;
        }
        let renewed = config
            .server(&route.name)
            .and_then(|server| Service::new(machine, &route.name, server).probe())
            .and_then(|_| gateway::renew(&config, &route.name));
        if let Err(error) = renewed {
            eprintln!("route {} not renewed: {error}", route.name);
        }
    }
}

fn on_gesture(machine: &Machine) -> Result<()> {
    screen::light(machine)?;
    holds::release(machine, "headless")?;
    state::update(machine, |s| {
        s.gesture_proven_at = Some(store::now());
        s.forget(ResourceKind::Hold, "headless");
        s.intent = Intent::Handheld;
    })
}

pub fn on_power(machine: &Machine, step: PowerStep, snapshot: &Snapshot) -> Result<()> {
    match step {
        PowerStep::None => Ok(()),
        PowerStep::Drain => {
            eprintln!("on battery ({}), draining agent work", snapshot.power.battery_percent);
            agents::set_admission(machine, Admission::Draining)
        }
        PowerStep::Shutdown => {
            eprintln!("battery is critical, saving and stopping owned services");
            let key = format!("critical-battery-{}", store::now());
            let action = crate::modes::Action::Down { countdown: 0, include_reused: false };
            jobs::submit(machine, &key, action).map(drop)
        }
    }
}

/// In media mode, hold the Deck awake exactly while PipeWire plays something.
fn on_media(machine: &Machine) -> Result<()> {
    if state::load(machine).intent != Intent::Media {
        return holds::release(machine, MEDIA_HOLD);
    }
    let text = machine.check(
        Cmd::new("pactl", ["--format=json", "list", "sink-inputs"]).env("XDG_RUNTIME_DIR", machine.runtime_dir()),
    )?;
    let streams: Vec<serde_json::Value> = serde_json::from_str(&text)?;
    if streams.iter().any(|s| s["corked"] == false) {
        holds::acquire(machine, MEDIA_HOLD, "media playback").map(drop)
    } else {
        holds::release(machine, MEDIA_HOLD)
    }
}

/// Used by `uninstall`: ends every unit deckctl may have started. Adopted services stay.
pub fn teardown(machine: &Machine, _config: &Config) -> Result<()> {
    if state::load(machine).dark {
        screen::light(machine)?;
    }
    let units =
        machine.check(machine.user_systemctl(["list-units", "--plain", "--no-legend", "--all", "deckctl-*"]))?;
    for unit in units.lines().filter_map(|l| l.split_whitespace().next()) {
        machine.run(machine.user_systemctl(["stop", unit]))?;
    }
    crate::control::uninstall(machine)?;
    let directory = machine.home.join(".config/systemd/user");
    for path in crate::platform::list(&directory) {
        if crate::platform::name(&path).starts_with("deckctl-") {
            std::fs::remove_file(&path).map_err(|e| Error::io(path.display(), e))?;
        }
    }
    machine.check(machine.user_systemctl(["daemon-reload"])).map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cable_swap_is_tolerated_and_steps_fire_once() {
        let start = Instant::now();
        let at = |s| start + Duration::from_secs(s);
        let mut policy = PowerPolicy::default();
        assert_eq!(policy.step(Tri::No, Some(80.0), at(0)), PowerStep::None);
        assert_eq!(policy.step(Tri::No, Some(80.0), at(30)), PowerStep::None);
        assert_eq!(policy.step(Tri::Yes, Some(80.0), at(40)), PowerStep::None);
        assert_eq!(policy.step(Tri::No, Some(80.0), at(50)), PowerStep::None);
        assert_eq!(policy.step(Tri::No, Some(80.0), at(100)), PowerStep::None);
        assert_eq!(policy.step(Tri::No, Some(80.0), at(110)), PowerStep::Drain);
        assert_eq!(policy.step(Tri::No, Some(79.0), at(120)), PowerStep::None);
        assert_eq!(policy.step(Tri::No, Some(12.0), at(130)), PowerStep::Shutdown);
        assert_eq!(policy.step(Tri::No, Some(11.0), at(135)), PowerStep::None);
    }

    #[test]
    fn a_missing_supply_reading_is_not_an_outage() {
        let mut policy = PowerPolicy::default();
        for second in 0..200 {
            assert_eq!(policy.step(Tri::Unknown, None, Instant::now() + Duration::from_secs(second)), PowerStep::None);
        }
    }
}
