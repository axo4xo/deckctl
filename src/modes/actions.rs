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
/// Retry after a session ended with a screen that did not come back.
const RETRY: Duration = Duration::from_secs(30);
const HEADLESS_HOLD: &str = "headless";
const AGENTS_HOLD: &str = "agents";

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
        Action::ServerStop { server, countdown } => {
            run.close_route(server);
            let result = run.stop(server, *countdown)?;
            run.unhold(&host_hold(server))?;
            Ok(result)
        }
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

    /// Returns whether the hold is new, so a failed step only takes back its own.
    fn hold(&mut self, owner: &str, why: &str) -> Result<bool> {
        let new = holds::acquire(self.machine, owner, why)?;
        // A hold from an earlier session is still deckctl's own, so it is never "reused".
        state::update(self.machine, |s| s.track(ResourceKind::Hold, owner, false))?;
        if new {
            self.info(format!("holding the Deck awake: {why}"));
        }
        Ok(new)
    }

    fn unhold(&mut self, owner: &str) -> Result<()> {
        holds::release(self.machine, owner)?;
        state::update(self.machine, |s| s.forget(ResourceKind::Hold, owner))
    }

    /// Hold, guard and a timed way back first. The panel goes dark last.
    fn headless(&mut self, intent: Intent) -> Result<Value> {
        let snapshot = telemetry::gather(self.machine);
        display::backend(snapshot.session)?;
        if let Some(game) = &snapshot.game {
            return Err(Error::refused(format!("game {} is running", game.appid))
                .hint("quit it first, deckctl does not hide a running game"));
        }
        let new = self.hold(HEADLESS_HOLD, "headless mode")?;
        let result = self.go_dark(intent, snapshot.session);
        if new && result.is_err() {
            self.unhold(HEADLESS_HOLD)?;
        }
        result
    }

    fn go_dark(&mut self, intent: Intent, session: SessionKind) -> Result<Value> {
        guard::start(self.machine)?;
        let generation = screen::claim_with_timer(self.machine, UNCONFIRMED)?;
        state::update(self.machine, |s| s.intent = intent)?;
        self.info("switching every display off");
        if let Err(error) = screen::darken(self.machine, session, generation) {
            // The switch may have worked and only its answer got lost, so ask for light again.
            if state::load(self.machine).generation == generation
                && let Err(error) = screen::light(self.machine)
            {
                self.warn(format!("the display does not react, the Deck tries again on its own: {}", error.message));
            }
            self.warn(format!("not dark: {}", error.message));
            return Ok(json!({ "dark": false, "degraded": error.message }));
        }
        let gesture_ready = guard::hears_buttons(self.machine);
        let proven = state::load(self.machine).gesture_proven_at.is_some() && gesture_ready;
        let timed_restore = if proven {
            screen::disarm_restore(self.machine, generation);
            self.info(format!("displays are off. To bring them back, {}", gesture::DESCRIPTION));
            None
        } else if let Err(error) = screen::extend_restore(self.machine, generation, UNPROVEN) {
            self.warn(format!(
                "the screen comes back in {} seconds, no longer timer could be set: {}",
                UNCONFIRMED.as_secs(),
                error.message
            ));
            Some(UNCONFIRMED.as_secs())
        } else {
            let reason = if gesture_ready {
                "because the button gesture was never proven. Run `deckctl recover test` once"
            } else {
                "because the volume buttons are not readable"
            };
            self.warn(format!("displays are off for {} minutes only, {reason}", UNPROVEN.as_secs() / 60));
            Some(UNPROVEN.as_secs())
        };
        Ok(json!({
            "dark": true,
            "generation": generation,
            "gesture_ready": gesture_ready,
            "timed_restore_seconds": timed_restore,
        }))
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
        let owner = host_hold(name);
        if config.keep_awake {
            self.hold(&owner, &format!("hosting {name}"))?;
        }
        let started = guard::start(self.machine).and_then(|()| self.start(name));
        let reused = match started {
            Ok(reused) => reused,
            Err(error) => {
                // Nothing is hosted, so the hold for it must go. A route is only requested later.
                if !self.service(name)?.is_active() {
                    self.unhold(&owner)?;
                    state::update(self.machine, |s| s.forget(ResourceKind::Service, name))?;
                }
                return Err(error);
            }
        };
        if config.public
            && let Err(error) = self.open_route(name)
        {
            self.warn(format!("{name} runs, but it is not public: {}", error.message));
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
        let _lock = state::lock(self.machine, crate::gateway::LOCK)?;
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
        self.service(name)?.probe().map_err(|error| {
            Error::refused(format!("{name} does not answer, so nothing was made public: {}", error.message))
                .hint(format!("deckctl server start {name}"))
        })?;
        guard::start(self.machine)?;
        self.open_route(name)?;
        Ok(json!({ "server": name, "public": true }))
    }

    fn hide(&mut self, name: &str) -> Result<Value> {
        // The guard renews under the same lock, so it cannot reopen what is being closed here.
        let _lock = state::lock(self.machine, crate::gateway::LOCK)?;
        state::update(self.machine, |s| s.forget(ResourceKind::Route, name))?;
        crate::gateway::release(self.config, name)?;
        Ok(json!({ "server": name, "public": false }))
    }

    /// An unreachable gateway closes the route itself when the lease ends.
    fn close_route(&mut self, name: &str) {
        if state::load(self.machine).uses(ResourceKind::Route, name)
            && let Err(error) = self.hide(name)
        {
            self.warn(format!("the route closes when its lease ends: {}", error.message));
        }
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
        let before = crate::agents::admission(self.machine);
        // Outlives `play`, so running jobs are not suspended when the screen comes back.
        let new = self.hold(AGENTS_HOLD, "agents may work")?;
        crate::agents::set_admission(self.machine, crate::agents::Admission::Enabled)?;
        state::update(self.machine, |s| s.track(ResourceKind::Agents, "agents", false))?;
        self.info("accepting new agent jobs");
        let result = self.headless(Intent::Work);
        if result.is_err() && new {
            crate::agents::set_admission(self.machine, before)?;
            state::update(self.machine, |s| s.forget(ResourceKind::Agents, "agents"))?;
            self.unhold(AGENTS_HOLD)?;
        }
        result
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
            if let Err(error) = service.countdown(countdown) {
                self.warn(format!("players could not be warned: {}", error.message));
            }
        }
        self.info(match self.config.server(name)?.kind {
            ServerKind::MinecraftJava => format!("saving and stopping {name}"),
            ServerKind::Command => format!("stopping {name}"),
        });
        service.stop()?;
        state::update(self.machine, |s| s.forget(ResourceKind::Service, name))?;
        Ok(json!({ "server": name, "stopped": true }))
    }

    /// Ends only what this session started: routes first, then services, then holds. One failing
    /// step must not keep the rest alive, so problems are collected and reported at the end.
    fn down(&mut self, countdown: u64, include_reused: bool) -> Result<Value> {
        let session = state::load(self.machine);
        let of_kind = |kind| session.resources.iter().filter(move |r| r.kind == kind);
        let mut problems = Vec::new();
        let mut kept = Vec::new();
        for resource in of_kind(ResourceKind::Route) {
            self.close_route(&resource.name);
        }
        if of_kind(ResourceKind::Agents).next().is_some()
            && let Err(error) = crate::agents::set_admission(self.machine, crate::agents::Admission::Draining)
        {
            problems.push(format!("agent jobs are still accepted: {}", error.message));
        }
        for resource in of_kind(ResourceKind::Service) {
            if resource.reused && !include_reused {
                if self.config.server(&resource.name).is_ok_and(|c| c.kind == ServerKind::MinecraftJava) {
                    // It may lose power soon or freeze in a suspend, so at least its world is on disk.
                    let _ = self.service(&resource.name)?.rcon("save-all flush");
                }
                self.info(format!("{} ran before this session, leaving it running", resource.name));
                kept.push(resource.name.clone());
            } else if let Err(error) = self.stop(&resource.name, countdown) {
                problems.push(format!("{} did not stop: {}", resource.name, error.message));
            }
        }
        // By name pattern, so holds whose record was lost end too.
        self.machine.run(self.machine.user_systemctl(["stop", "deckctl-hold-*"]))?;
        if !holds::all_released(self.machine) {
            problems.push("a sleep hold is still active".into());
        }
        state::update(self.machine, |s| {
            // A service that did not stop stays on record, so the next `down` tries again.
            s.resources.retain(|r| r.kind == ResourceKind::Service && !kept.contains(&r.name));
            s.intent = Intent::Handheld;
        })?;
        // Also after an earlier attempt that recorded "on" but left the panel off.
        if (session.dark || display::is_dark(self.machine))
            && let Err(error) = screen::light(self.machine)
        {
            problems.push(format!("the screen did not come back: {}", error.message));
        }
        if display::is_dark(self.machine) {
            // The buttons and a timer stay, because they are the only way back now.
            screen::arm_restore(self.machine, state::load(self.machine).generation, RETRY)?;
        } else {
            self.machine.run(self.machine.user_systemctl(["stop", "deckctl-restore-*"]))?;
            guard::stop(self.machine)?;
        }
        if !problems.is_empty() {
            return Err(Error::command(problems.join(". ")).hint("run `deckctl down` again, or `deckctl recover`"));
        }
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
        self.unhold(AGENTS_HOLD)?;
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
        let snapshot = telemetry::gather(self.machine);
        guard::start(self.machine)?;
        if !guard::hears_buttons(self.machine) {
            return Err(Error::unsupported("the guard cannot read the volume buttons")
                .hint("run `deckctl down` and try again while the Deck shows Gaming Mode or the desktop"));
        }
        let was_dark = state::load(self.machine).dark;
        let generation = screen::claim_with_timer(self.machine, WINDOW)?;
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

/// Independent of config, network, saved state and running jobs. Timers and buttons stay active
/// until the screen is really on.
pub fn recover(machine: &Machine) -> Result<Value> {
    let mut steps = Vec::new();
    // Damaged state loads as a fresh one. The clock keeps the new number above any older timer.
    let recorded = state::update(machine, |s| {
        s.generation = (s.generation + 1).max(crate::store::now() as u64);
        s.dark = false;
        s.intent = Intent::Handheld;
        s.forget(ResourceKind::Hold, HEADLESS_HOLD);
    });
    if let Err(error) = recorded {
        steps.push(format!("the state cannot be saved: {}", error.message));
    }
    stop_units(machine, "deckctl-job-*", &mut steps);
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
    stop_units(machine, "deckctl-restore-*", &mut steps);
    stop_units(machine, "deckctl-hold-headless.service", &mut steps);
    Ok(json!({ "steps": steps }))
}

/// Leaves backups and benchmarks alone: they do not touch the screen, and a killed backup would
/// leave the world's saving switched off.
fn stop_units(machine: &Machine, pattern: &str, steps: &mut Vec<String>) {
    let units = machine.check(machine.user_systemctl(["list-units", "--plain", "--no-legend", "--all", pattern]));
    for unit in units.unwrap_or_default().lines().filter_map(|l| l.split_whitespace().next()) {
        let harmless = unit
            .strip_prefix("deckctl-job-")
            .and_then(|id| super::jobs::get(machine, id.trim_end_matches(".service")).ok())
            .is_some_and(|job| matches!(job.action, Action::Backup { .. } | Action::Benchmark { .. }));
        if !harmless && machine.run(machine.user_systemctl(["stop", unit])).is_ok_and(|o| o.ok()) {
            steps.push(format!("stopped {unit}"));
        }
    }
}

fn host_hold(server: &str) -> String {
    format!("host-{server}")
}
