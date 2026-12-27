//! The controller's side of waking: everything here works while the Deck is unreachable.
use std::cell::RefCell;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::json;

use super::app::{App, QUICK};
use super::args::WakeCommand;
use super::{output, view};
use crate::config::{Cidr, Editor, HostConfig, MacAddr};
use crate::error::{Error, Kind, Result};
use crate::platform::RealRunner;
use crate::power::sleep::SleepReport;
use crate::protocol::{Envelope, Hello, Overview, Request};
use crate::telemetry::SessionKind;
use crate::transport::{Ssh, SshTransport, call_as};
use crate::wake::inspect::SetupResult;
use crate::wake::{self, Report, Route, WakePath, World};
use crate::{paths, store};

pub fn run(app: &App, command: Option<WakeCommand>) -> Result<()> {
    match command {
        None if app.global.dry_run => app.say(&describe(app)?),
        None => {
            let report = ensure(app)?;
            app.show(&report, view::wake_report);
        }
        Some(WakeCommand::Doctor) => doctor(app)?,
        Some(WakeCommand::Setup { interface, reconnect }) => setup(app, interface, reconnect)?,
        Some(WakeCommand::Restore) => {
            let count: usize = app.call(Request::WakeRestore, QUICK)?;
            app.show(&json!({ "restored": count }), |_| match count {
                0 => "deckctl had not changed any wake setting\n".into(),
                n => format!("restored {n} original setting(s)\n"),
            });
        }
        Some(WakeCommand::Test { asleep, i_can_press_the_button }) => test(app, asleep, i_can_press_the_button)?,
    }
    Ok(())
}

struct Controller<'a> {
    name: &'a str,
    host: &'a HostConfig,
    started: Instant,
    mac: RefCell<Option<MacAddr>>,
}

impl<'a> Controller<'a> {
    fn new(name: &'a str, host: &'a HostConfig) -> Self {
        Self { name, host, started: Instant::now(), mac: RefCell::new(None) }
    }

    fn ask<T: serde::de::DeserializeOwned>(&self, request: Request) -> Result<T> {
        let transport = SshTransport::fresh(self.name, self.host)?;
        call_as(&transport, &Envelope::new(request, false), Duration::from_secs(10), &mut |_| {})
    }
}

impl World for Controller<'_> {
    fn hello(&self) -> Result<Hello> {
        self.ask(Request::Hello)
    }

    fn session(&self) -> Result<SessionKind> {
        self.ask::<Overview>(Request::Status).map(|o| o.snapshot.session)
    }

    fn route(&self) -> Result<Route> {
        let (mac, route) = wake::plan(&self.host.wake, &wake::local_addresses(), wake::router_mac(&RealRunner))?;
        *self.mac.borrow_mut() = Some(mac);
        Ok(route)
    }

    fn send(&self, route: &Route) -> Result<usize> {
        let mac = self.mac.borrow().ok_or_else(|| Error::usage("no wake target"))?;
        match route {
            Route::Local { source, broadcast, .. } => wake::send(mac, *source, *broadcast),
            // The relay pins its own target, so nothing is passed along.
            Route::Relay { ssh } => {
                let ssh = Ssh::fresh(ssh)?;
                let output = ssh.run(&ssh.cmd(&["wake"])?)?;
                if output.ok() {
                    Ok(1)
                } else {
                    Err(Error::command(format!("the wake relay refused: {}", output.stderr.trim())))
                }
            }
        }
    }

    fn elapsed(&self) -> Duration {
        self.started.elapsed()
    }

    fn pause(&self, duration: Duration) {
        std::thread::sleep(duration);
    }
}

pub fn ensure(app: &App) -> Result<Report> {
    let (name, host) = app.host()?;
    if host.local {
        return Err(Error::usage("this is the Deck itself, it is already awake"));
    }
    let timeout = Duration::from_secs(host.wake.timeout_seconds);
    let report =
        wake::ensure_awake(&Controller::new(&name, &host), host.identity.as_deref(), timeout, &mut output::progress)?;
    if report.outcome == wake::Outcome::Woken {
        // The shared connection may still point at the sleeping network stack.
        SshTransport::drop_shared_connection(&host)?;
    }
    Ok(report)
}

/// For --dry-run: probes the host, but sends nothing.
pub fn describe(app: &App) -> Result<String> {
    let (name, host) = app.host()?;
    let controller = Controller::new(&name, &host);
    match controller.hello() {
        Ok(_) => Ok(format!("{name} is already awake, no wake request needed")),
        Err(error) if error.kind == Kind::Unreachable => {
            Ok(format!("{name} does not answer, a wake request would go over {}", controller.route()?))
        }
        Err(error) => Err(error),
    }
}

/// Whatever the client asked for, only the target pinned in this machine's config gets a packet.
pub fn relay(app: &App) -> Result<()> {
    let (_, host) = app.host()?;
    match wake::plan(&host.wake, &wake::local_addresses(), wake::router_mac(&RealRunner))? {
        (mac, Route::Local { source, broadcast, .. }) => wake::send(mac, source, broadcast).map(drop),
        (_, Route::Relay { .. }) => Err(Error::refused("a wake relay must be in the home network itself")),
    }
}

fn cache(name: &str) -> Result<PathBuf> {
    Ok(paths::state_dir()?.join("hosts").join(format!("{name}.wake.json")))
}

fn doctor(app: &App) -> Result<()> {
    let (name, host) = app.host()?;
    let live = app.call::<Vec<WakePath>>(Request::WakeInspect, QUICK);
    let (paths, online) = match live {
        Ok(paths) => {
            store::write_json(&cache(&name)?, &paths)?;
            (paths, true)
        }
        Err(error) if error.kind == Kind::Unreachable => {
            (store::read_json::<Vec<WakePath>>(&cache(&name)?)?.unwrap_or_default(), false)
        }
        Err(error) => return Err(error),
    };
    let sender =
        wake::plan(&host.wake, &wake::local_addresses(), wake::router_mac(&RealRunner)).map(|(_, route)| route);
    let trials = trials(&name)?;
    let value = json!({
        "online": online,
        "paths": paths,
        "sender": match &sender { Ok(route) => json!(route), Err(error) => json!({ "missing": error.message }) },
        "last_trial": trials.last(),
    });
    app.show(&value, |_| view::wake_doctor(&name, online, &paths, &sender, trials.last()));
    Ok(())
}

fn setup(app: &App, interface: Option<String>, reconnect: bool) -> Result<()> {
    let (name, host) = app.host()?;
    if host.local {
        return Err(Error::usage("run this from the machine that will send the wake request"));
    }
    let result: SetupResult = app.call(Request::WakeSetup { interface, reconnect }, 40)?;
    let address =
        result.path.address.as_deref().ok_or_else(|| Error::unsupported("the adapter has no IPv4 address"))?;
    let network: Cidr = address.parse()?;
    let here = wake::local_addresses().into_iter().any(|a| a.network == network);
    // Only record the router when this machine is really on the Deck's network.
    let router = if here { wake::router_mac(&RealRunner) } else { None };
    if !app.global.dry_run {
        let mac: MacAddr = result.path.mac.parse()?;
        let mut editor = Editor::open(&app.config_path)?;
        let method = if result.path.wireless { "wifi" } else { "ethernet" };
        editor.set(&["host", &name, "wake", "method"], method)?;
        editor.set(&["host", &name, "wake", "mac"], mac.to_string())?;
        editor.set(&["host", &name, "wake", "network"], network.to_string())?;
        editor.set(&["host", &name, "wake", "broadcast"], network.broadcast().to_string())?;
        if let Some(router) = router {
            editor.set(&["host", &name, "wake", "router_mac"], router.to_string())?;
        }
        editor.save(&app.config_path)?;
        store::write_json(&cache(&name)?, &vec![result.path.clone()])?;
    }
    app.show(&result, |r| view::wake_setup(r, here, app.global.dry_run));
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Trial {
    pub at: i64,
    pub interface: String,
    pub asleep_seconds: u64,
    pub report: Report,
    /// The kernel counted a new suspend, so the Deck really slept.
    pub slept: bool,
    pub stayed_awake: bool,
}

fn trials(name: &str) -> Result<Vec<Trial>> {
    Ok(store::read_json(&trials_file(name)?)?.unwrap_or_default())
}

fn trials_file(name: &str) -> Result<PathBuf> {
    Ok(paths::state_dir()?.join("hosts").join(format!("{name}.wake-trials.json")))
}

/// One supervised suspend and wake. Every claim in the result was observed.
fn test(app: &App, asleep: u64, confirmed: bool) -> Result<()> {
    let (name, host) = app.host()?;
    if !confirmed {
        return Err(Error::refused("a failed wake needs someone at the Deck")
            .hint("stay next to it and add --i-can-press-the-button"));
    }
    if !(20..=3600).contains(&asleep) {
        return Err(Error::usage("--asleep must be between 20 and 3600 seconds"));
    }
    let controller = Controller::new(&name, &host);
    let route = controller.route()?;
    let paths: Vec<WakePath> = app.call(Request::WakeInspect, QUICK)?;
    let path = paths
        .into_iter()
        .find(|p| host.wake.mac.is_some_and(|mac| p.mac == mac.to_string()))
        .ok_or_else(|| Error::unsupported("the configured adapter is not present"))?;
    if let Some(missing) = path.missing().first() {
        return Err(Error::unsupported(format!("not ready for a trial: {missing}")));
    }
    let before: u64 = app.call(Request::SuspendCount, QUICK)?;
    if app.global.dry_run {
        app.say(&format!("would suspend {name} for {asleep} s and wake it over {route}"));
        return Ok(());
    }
    let sleep: SleepReport = app.call(Request::Sleep, QUICK)?;
    if !sleep.submitted {
        return Err(Error::refused(view::sleep(&sleep).trim().to_string()));
    }
    output::progress("suspending, waiting until it stops answering");
    let deadline = Instant::now() + Duration::from_secs(60);
    while !matches!(controller.hello(), Err(e) if e.kind == Kind::Unreachable) {
        if Instant::now() >= deadline {
            return Err(Error::command("the Deck never went to sleep"));
        }
        std::thread::sleep(Duration::from_secs(2));
    }
    output::progress(&format!("asleep, waiting {asleep} s"));
    std::thread::sleep(Duration::from_secs(asleep));
    let report = ensure(app)?;
    let after: u64 = controller.ask(Request::SuspendCount)?;
    output::progress("watching for 30 s, in case it falls asleep again");
    std::thread::sleep(Duration::from_secs(30));
    let later = controller.ask::<u64>(Request::SuspendCount);
    let trial = Trial {
        at: store::now(),
        interface: path.interface,
        asleep_seconds: asleep,
        slept: after > before && report.outcome == wake::Outcome::Woken,
        stayed_awake: later.is_ok_and(|count| count == after),
        report,
    };
    let mut all = trials(&name)?;
    all.push(trial.clone());
    store::write_json(&trials_file(&name)?, &all)?;
    app.show(&trial, view::wake_trial);
    if trial.slept && trial.stayed_awake { Ok(()) } else { Err(Error::command("the trial did not prove a clean wake")) }
}
