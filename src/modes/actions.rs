//! The work behind `host`, `headless`, `work`, `play`, `desktop`, `down` and `mode`.
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::screen;
use super::state::{self, Intent, ResourceKind};
use crate::config::{Config, ServerKind};
use crate::deploy::run::Place;
use crate::error::{Error, Kind, Result};
use crate::platform::{Cmd, Machine};
use crate::power::{display, gesture, guard, holds};
use crate::protocol::{Event, Level};
use crate::services::{self, Service};
use crate::telemetry::{self, SessionKind, Snapshot, Tri};
use crate::transport::OnEvent;

/// Safety net while a dark transition is not confirmed yet.
const UNCONFIRMED: Duration = Duration::from_secs(45);
/// How long the screen may stay dark before the button gesture has been proven once.
const UNPROVEN: Duration = Duration::from_secs(20 * 60);
const HEADLESS_HOLD: &str = "headless";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "kebab-case")]
pub enum Action {
    Headless,
    Host { server: String },
    Work,
    Play,
    Desktop,
    Down { countdown: u64, include_reused: bool },
    Portable,
    Media,
    ServerStart { server: String },
    ServerStop { server: String, countdown: u64 },
    ServerRestart { server: String, countdown: u64 },
    Backup { server: String },
    RecoveryTest,
    Expose { server: String },
    Hide { server: String },
    Benchmark { project: String, seconds: u64, place: Option<Place> },
}

impl Action {
    pub fn label(&self) -> &'static str {
        match self {
            Action::Headless => "headless",
            Action::Host { .. } => "host",
            Action::Work => "work",
            Action::Play => "play",
            Action::Desktop => "desktop",
            Action::Down { .. } => "down",
            Action::Portable => "mode portable",
            Action::Media => "mode media",
            Action::ServerStart { .. } => "server start",
            Action::ServerStop { .. } => "server stop",
            Action::ServerRestart { .. } => "server restart",
            Action::Backup { .. } => "server backup",
            Action::RecoveryTest => "recover test",
            Action::Expose { .. } => "net expose",
            Action::Hide { .. } => "net hide",
            Action::Benchmark { .. } => "benchmark",
        }
    }

    /// Transitions exclude each other. A long benchmark must not delay `play`.
    pub fn lock(&self) -> &'static str {
        match self {
            Action::Benchmark { .. } => "benchmark",
            _ => "transition",
        }
    }
}

struct Run<'a> {
    machine: &'a Machine,
    config: &'a Config,
    report: OnEvent<'a>,
}

pub fn perform(machine: &Machine, config: &Config, action: &Action, report: OnEvent) -> Result<Value> {
    let mut run = Run { machine, config, report };
    match action {
        Action::Headless => run.headless(Intent::Headless),
        Action::Host { server } => run.host(server),
        Action::Work => run.work(),
        Action::Play => run.show(SessionKind::Gamescope),
        Action::Desktop => run.show(SessionKind::Plasma),
        Action::Down { countdown, include_reused } => run.down(*countdown, *include_reused),
        Action::Portable => run.portable(),
        Action::Media => run.media(),
        Action::ServerStart { server } => run.start(server).map(|reused| json!({ "server": server, "reused": reused })),
        Action::ServerStop { server, countdown } => run.stop(server, *countdown),
        Action::ServerRestart { server, countdown } => {
            run.stop(server, *countdown)?;
            run.start(server).map(|_| json!({ "server": server }))
        }
        Action::Backup { server } => {
            run.info("backing up, the world stays online");
            let service = Service::new(machine, server, config.server(server)?);
            Ok(serde_json::to_value(services::backup::create(&service)?)?)
        }
        Action::RecoveryTest => run.recovery_test(),
        Action::Expose { server } => run.expose(server),
        Action::Hide { server } => run.hide(server),
        Action::Benchmark { project, seconds, place } => run.benchmark(project, *seconds, *place),
    }
}

impl Run<'_> {
    fn info(&mut self, message: impl Into<String>) {
        (self.report)(Event::new(Level::Info, message));
    }

    fn warn(&mut self, message: impl Into<String>) {
        (self.report)(Event::new(Level::Warn, message));
    }

    fn service<'b>(&'b self, name: &'b str) -> Result<Service<'b>> {
        Ok(Service::new(self.machine, name, self.config.server(name)?))
    }

    fn hold(&mut self, owner: &str, why: &str) -> Result<()> {
        let new = holds::acquire(self.machine, owner, why)?;
        // A hold from an earlier session is still deckctl's own, so it is never "reused".
        state::update(self.machine, |s| s.track(ResourceKind::Hold, owner, false))?;
        if new {
            self.info(format!("holding the Deck awake: {why}"));
        }
        Ok(())
    }

    /// Hold, guard and a timed way back first. The panel goes dark last.
    fn headless(&mut self, intent: Intent) -> Result<Value> {
        let snapshot = telemetry::gather(self.machine);
        display::backend(snapshot.session)?;
        if let Some(game) = &snapshot.game {
            return Err(Error::refused(format!("game {} is running", game.appid))
                .hint("quit it first, deckctl does not hide a running game"));
        }
        self.hold(HEADLESS_HOLD, "headless mode")?;
        guard::start(self.machine)?;
        let generation = screen::claim_dark(self.machine)?;
        state::update(self.machine, |s| s.intent = intent)?;
        screen::arm_restore(self.machine, generation, UNCONFIRMED)?;
        self.info("switching every display off");
        if let Err(error) = screen::darken(self.machine, snapshot.session, generation) {
            screen::disarm_restore(self.machine, generation);
            if state::load(self.machine).generation == generation {
                let _ = screen::light(self.machine);
            }
            self.warn(format!("the screen is still on: {}", error.message));
            return Ok(json!({ "dark": false, "degraded": error.message }));
        }
        let gesture_ready = gesture::device(self.machine).is_some();
        let proven = state::load(self.machine).gesture_proven_at.is_some() && gesture_ready;
        if proven {
            screen::disarm_restore(self.machine, generation);
            self.info(format!("displays are off. To bring them back, {}", gesture::DESCRIPTION));
        } else {
            // Replace the short timer by a long one instead of leaving no local way back.
            screen::disarm_restore(self.machine, generation);
            screen::arm_restore(self.machine, generation, UNPROVEN)?;
            self.warn(format!(
                "displays are off for {} minutes only, because the button gesture was never proven. Run `deckctl recover test` once",
                UNPROVEN.as_secs() / 60
            ));
        }
        Ok(
            json!({ "dark": true, "generation": generation, "gesture_ready": gesture_ready, "timed_restore_seconds": if proven { Value::Null } else { json!(UNPROVEN.as_secs()) } }),
        )
    }

    fn preflight(&mut self, name: &str, snapshot: &Snapshot) -> Result<()> {
        let config = self.config.server(name)?;
        if config.require_ac && snapshot.power.ac != Tri::Yes {
            return Err(
                Error::refused(format!("{name} needs AC power")).hint("plug the Deck in, or set require_ac = false")
            );
        }
        let free = snapshot.memory.available.value.unwrap_or(0.0);
        if free < config.min_free_memory_mb as f64 {
            return Err(Error::refused(format!("only {free:.0} MiB of memory are free")));
        }
        Ok(())
    }

    /// Starts or reuses a service and waits until it really answers. Returns whether it was reused.
    fn start(&mut self, name: &str) -> Result<bool> {
        let service = Service::new(self.machine, name, self.config.server(name)?);
        let reused = service.is_active();
        if reused {
            self.info(format!("{name} is already running, reusing it"));
        } else {
            self.preflight(name, &telemetry::gather(self.machine))?;
            self.info(format!("starting {name}"));
            service.start()?;
        }
        state::update(self.machine, |s| s.track(ResourceKind::Service, name, reused))?;
        let ready = service.wait_ready()?;
        self.info(format!("{name} is ready: {ready}"));
        Ok(reused)
    }

    fn host(&mut self, name: &str) -> Result<Value> {
        let config = self.config.server(name)?.clone();
        let owner = format!("host-{name}");
        if config.keep_awake {
            self.hold(&owner, &format!("hosting {name}"))?;
        }
        guard::start(self.machine)?;
        let reused = match self.start(name) {
            Ok(reused) => reused,
            Err(error) => {
                // Nothing is hosted, so the hold for it must go. A route is only requested later.
                if !self.service(name)?.is_active() {
                    holds::release(self.machine, &owner)?;
                    state::update(self.machine, |s| {
                        s.forget(ResourceKind::Hold, &owner);
                        s.forget(ResourceKind::Service, name);
                    })?;
                }
                return Err(error);
            }
        };
        if config.public {
            self.open_route(name)?;
        }
        // From here on the world is healthy. A network or display problem must not take it down.
        let public = config.public_address.as_deref().map(|address| self.check_public(name, address));
        let screen = match self.headless(Intent::Host) {
            Ok(screen) => screen,
            Err(error) => {
                self.warn(format!("{name} keeps running, but the screen is still on: {}", error.message));
                json!({ "dark": false, "degraded": error.message })
            }
        };
        let pid = self.service(name)?.state().pid;
        Ok(json!({ "server": name, "reused": reused, "pid": pid, "public": public, "screen": screen }))
    }

    fn open_route(&mut self, name: &str) -> Result<()> {
        // Tracked first, so `down` also closes a route whose answer got lost.
        state::update(self.machine, |s| s.track(ResourceKind::Route, name, false))?;
        crate::gateway::renew(self.config, name)?;
        self.info(format!("the gateway forwards to {name} while this Deck keeps renewing it"));
        Ok(())
    }

    fn check_public(&mut self, name: &str, address: &str) -> Value {
        match crate::gateway::path_test(address, 3) {
            Ok(test) => {
                self.info(format!("{address} answers from outside, {:.0} ms", test.median_ms));
                json!(test)
            }
            Err(error) => {
                self.warn(format!("{name} runs, but {address} does not answer: {}", error.message));
                json!({ "address": address, "problem": error.message })
            }
        }
    }

    fn expose(&mut self, name: &str) -> Result<Value> {
        let config = self.config.server(name)?;
        if !config.public {
            return Err(Error::refused(format!("{name} is private"))
                .hint(format!("set public = true in [server.{name}], then run `deckctl bootstrap`")));
        }
        self.service(name)?.probe()?;
        guard::start(self.machine)?;
        self.open_route(name)?;
        Ok(json!({ "server": name, "public": true }))
    }

    fn hide(&mut self, name: &str) -> Result<Value> {
        // Forgotten first, so the guard cannot renew it in between.
        state::update(self.machine, |s| s.forget(ResourceKind::Route, name))?;
        crate::gateway::release(self.config, name)?;
        Ok(json!({ "server": name, "public": false }))
    }

    fn benchmark(&mut self, project: &str, seconds: u64, place: Option<Place>) -> Result<Value> {
        const HOLD: &str = "benchmark";
        holds::acquire(self.machine, HOLD, &format!("measuring {project}"))?;
        let result = crate::deploy::bench::run(self.machine, project, seconds, place, self.report);
        holds::release(self.machine, HOLD)?;
        Ok(serde_json::to_value(result?)?)
    }

    fn work(&mut self) -> Result<Value> {
        work_ready(self.machine, self.config)?;
        crate::agents::set_admission(self.machine, crate::agents::Admission::Enabled)?;
        state::update(self.machine, |s| s.track(ResourceKind::Agents, "agents", false))?;
        self.info("accepting new agent jobs");
        self.headless(Intent::Work)
    }

    /// Makes a session visible. Services, routes and their holds stay exactly as they are.
    fn show(&mut self, wanted: SessionKind) -> Result<Value> {
        let current = telemetry::gather(self.machine).session;
        let before = self.services();
        if current == wanted {
            screen::light(self.machine)?;
        } else {
            self.switch_session(current, wanted)?;
        }
        holds::release(self.machine, HEADLESS_HOLD)?;
        state::update(self.machine, |s| {
            s.forget(ResourceKind::Hold, HEADLESS_HOLD);
            s.intent = Intent::Handheld;
        })?;
        let after = self.services();
        if before != after {
            return Err(Error::command(format!("a service changed during the switch: {before:?} became {after:?}")));
        }
        self.info("the screen is on, everything else kept running");
        Ok(json!({ "session": wanted, "services": after }))
    }

    /// Process identity of every running service, to prove that a transition left them alone.
    fn services(&self) -> Vec<(String, u32)> {
        self.config
            .server
            .iter()
            .filter_map(|(name, config)| Some((name.clone(), Service::new(self.machine, name, config).state().pid?)))
            .collect()
    }

    fn switch_session(&mut self, current: SessionKind, wanted: SessionKind) -> Result<()> {
        if let Some(game) = telemetry::gather(self.machine).game {
            return Err(Error::refused(format!("game {} is running, a session switch would end it", game.appid)));
        }
        if crate::ops::doctor::linger_enabled(self.machine) != Some(true) && !self.services().is_empty() {
            return Err(Error::refused("services could stop during the session switch, because lingering is off")
                .hint("run `deckctl bootstrap --linger` once"));
        }
        let verb = match wanted {
            SessionKind::Plasma => "switch-to-desktop-mode",
            _ => "switch-to-game-mode",
        };
        self.info(format!("switching from {current:?} to {wanted:?}"));
        self.machine.check(Cmd::new("steamosctl", [verb]).timeout(30))?;
        let deadline = std::time::Instant::now() + Duration::from_secs(60);
        while telemetry::gather(self.machine).session != wanted {
            if std::time::Instant::now() >= deadline {
                return Err(Error::timeout("the other session did not appear within 60 s"));
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        screen::light(self.machine).map(drop)
    }

    fn stop(&mut self, name: &str, countdown: u64) -> Result<Value> {
        let service = Service::new(self.machine, name, self.config.server(name)?);
        if !service.is_active() {
            return Ok(json!({ "server": name, "stopped": false }));
        }
        if countdown > 0 && service.players().is_ok_and(|p| p.online > 0) {
            self.info(format!("warning players, stopping in {countdown} s"));
            service.countdown(countdown)?;
        }
        self.info(match self.config.server(name)?.kind {
            ServerKind::MinecraftJava => format!("saving and stopping {name}"),
            ServerKind::Command => format!("stopping {name}"),
        });
        service.stop()?;
        state::update(self.machine, |s| s.forget(ResourceKind::Service, name))?;
        Ok(json!({ "server": name, "stopped": true }))
    }

    /// Ends only what this session started: routes first, then services, then holds.
    fn down(&mut self, countdown: u64, include_reused: bool) -> Result<Value> {
        let session = state::load(self.machine);
        let mut kept = Vec::new();
        for resource in &session.resources {
            match resource.kind {
                ResourceKind::Route => {
                    // An unreachable gateway closes the route itself when the lease ends.
                    if let Err(error) = self.hide(&resource.name) {
                        self.warn(format!("the route closes when its lease ends: {}", error.message));
                    }
                }
                ResourceKind::Agents => crate::agents::set_admission(self.machine, crate::agents::Admission::Draining)?,
                ResourceKind::Service | ResourceKind::Hold => {}
            }
        }
        for resource in session.resources.iter().filter(|r| r.kind == ResourceKind::Service) {
            if resource.reused && !include_reused {
                if self.config.server(&resource.name).is_ok_and(|c| c.kind == ServerKind::MinecraftJava) {
                    // It may lose power soon or freeze in a suspend, so at least its world is on disk.
                    let _ = self.service(&resource.name)?.rcon("save-all flush");
                }
                self.info(format!("{} ran before this session, leaving it running", resource.name));
                kept.push(resource.name.clone());
            } else {
                self.stop(&resource.name, countdown)?;
            }
        }
        for resource in session.resources.iter().filter(|r| r.kind == ResourceKind::Hold) {
            holds::release(self.machine, &resource.name)?;
        }
        // Also catches holds whose record was lost.
        self.machine.run(self.machine.user_systemctl(["stop", "deckctl-hold-*"]))?;
        state::update(self.machine, |s| {
            s.resources.clear();
            s.intent = Intent::Handheld;
        })?;
        if session.dark
            && let Err(error) = screen::light(self.machine)
        {
            self.warn(format!("could not switch the screen on: {}", error.message));
        }
        if !state::load(self.machine).dark {
            self.machine.run(self.machine.user_systemctl(["stop", "deckctl-restore-*"]))?;
        }
        guard::stop(self.machine)?;
        let holds = holds::blocking_sleep(self.machine);
        self.info(if holds.is_empty() {
            "nothing of deckctl's keeps the Deck awake any more".into()
        } else {
            format!("{} other sleep holds remain", holds.len())
        });
        Ok(json!({ "kept_running": kept, "remaining_holds": holds }))
    }

    /// Battery first: no new agent work, no headless hold. Running worlds are reported, not ended.
    fn portable(&mut self) -> Result<Value> {
        crate::agents::set_admission(self.machine, crate::agents::Admission::Draining)?;
        let result = self.show(SessionKind::Gamescope)?;
        for (name, _) in self.services() {
            self.warn(format!("{name} is still running and uses battery, stop it with `deckctl server stop {name}`"));
        }
        Ok(result)
    }

    /// Inhibits idle sleep only while something plays.
    fn media(&mut self) -> Result<Value> {
        guard::start(self.machine)?;
        state::update(self.machine, |s| s.intent = Intent::Media)?;
        self.info("the Deck stays awake while audio plays");
        Ok(json!({ "intent": "media" }))
    }

    /// Goes dark for a short, timed moment so a person can prove the button gesture.
    fn recovery_test(&mut self) -> Result<Value> {
        const WINDOW: Duration = Duration::from_secs(30);
        if gesture::device(self.machine).is_none() {
            return Err(Error::unsupported("this user cannot read the volume buttons"));
        }
        let snapshot = telemetry::gather(self.machine);
        guard::start(self.machine)?;
        let was_dark = state::load(self.machine).dark;
        let generation = screen::claim_dark(self.machine)?;
        screen::arm_restore(self.machine, generation, WINDOW)?;
        self.info(format!("going dark for {} s. Now {}", WINDOW.as_secs(), gesture::DESCRIPTION));
        screen::darken(self.machine, snapshot.session, generation)?;
        let started = std::time::Instant::now();
        while state::load(self.machine).generation == generation {
            if started.elapsed() > WINDOW + Duration::from_secs(15) {
                screen::light(self.machine)?;
                return Err(Error::new(Kind::Command, "neither the gesture nor the timer restored the screen in time"));
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let proven = state::load(self.machine).gesture_proven_at.is_some_and(|at| at >= crate::store::now() - 60);
        if proven {
            screen::disarm_restore(self.machine, generation);
            self.info("the button gesture works");
        } else {
            self.warn("the timer brought the screen back, the gesture was not seen");
        }
        if !was_dark && state::load(self.machine).resources.is_empty() {
            guard::stop(self.machine)?;
        }
        Ok(json!({ "gesture_proven": proven, "timer_works": !proven }))
    }
}

/// Going dark for agents that cannot run would only look like success.
pub fn work_ready(machine: &Machine, config: &Config) -> Result<()> {
    let agents = crate::agents::status(machine, config)?;
    if agents.t3.ready {
        return Ok(());
    }
    Err(Error::unsupported(format!("T3 is not ready on this Deck: {}", agents.t3.detail))
        .hint("see `deckctl t3 doctor`"))
}

/// Independent of config, network, saved state and running jobs.
pub fn recover(machine: &Machine) -> Result<Value> {
    let mut steps = Vec::new();
    // Damaged state loads as a fresh one. The clock keeps the new number above any older timer.
    state::update(machine, |s| {
        s.generation = (s.generation + 1).max(crate::store::now() as u64);
        s.dark = false;
        s.intent = Intent::Handheld;
        s.forget(ResourceKind::Hold, HEADLESS_HOLD);
    })?;
    let units = machine.check(machine.user_systemctl([
        "list-units",
        "--plain",
        "--no-legend",
        "--all",
        "deckctl-job-*",
        "deckctl-restore-*",
        "deckctl-hold-headless.service",
    ]));
    for unit in units.unwrap_or_default().lines().filter_map(|l| l.split_whitespace().next()) {
        if machine.run(machine.user_systemctl(["stop", unit])).is_ok_and(|o| o.ok()) {
            steps.push(format!("stopped {unit}"));
        }
    }
    let session = telemetry::gather(machine).session;
    if display::backend(session).is_err() {
        machine
            .check(Cmd::new("steamosctl", ["switch-to-game-mode"]).timeout(30))
            .map_err(|e| e.hint("hold the power button for 10 s to force a restart if the screen stays dark"))?;
        steps.push("requested Gaming Mode".into());
        std::thread::sleep(Duration::from_secs(10));
    }
    screen::light(machine)?;
    steps.push("display is on".into());
    if display::ensure_visible_brightness(machine) {
        steps.push("raised the brightness from almost zero".into());
    }
    Ok(json!({ "steps": steps }))
}
