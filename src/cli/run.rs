use std::os::unix::process::CommandExt;
use std::process::ExitCode;
use std::time::Duration;

use clap::CommandFactory;
use serde_json::json;

use super::app::{App, QUICK};
use super::args::{Cli, Command, FanCommand, InternalCommand, Preset, RecoverCommand};
use super::flow::{self, FOLLOW, act};
use super::{dev, docker, net, output, remote, setup, view, wake};
use crate::config::{Config, Editor};
use crate::error::{Error, Result};
use crate::modes::{Action, jobs, screen};
use crate::platform::Machine;
use crate::power::guard;
use crate::protocol::{Overview, Request};
use crate::telemetry::{Process, Snapshot};
use crate::transport::Ssh;

pub fn run(cli: Cli) -> Result<ExitCode> {
    let app = App::new(cli.global)?;
    match cli.command {
        Command::Version => setup::version(&app)?,
        Command::Init => setup::init(&app)?,
        Command::Connect { name, ssh, gateway } => setup::connect(&app, &name, ssh.as_deref(), gateway.as_deref())?,
        Command::Bootstrap { rollback: true, .. } => app.say(&crate::setup::rollback(&app.host()?.1)?),
        Command::Bootstrap { binary, linger, .. } => setup::bootstrap(&app, binary, linger)?,
        Command::Uninstall { purge } => setup::uninstall(&app, purge)?,
        Command::Status => {
            let name = app.host()?.0;
            app.show(&overview(&app)?, |o| view::overview(&name, o));
        }
        Command::Doctor => return setup::doctor(&app),
        Command::Ssh { command } => return Err(ssh(&app, &command)),
        Command::Docker { command } => docker::run(&app, &command)?,
        Command::Top { interval } => top(&app, interval)?,
        Command::Sensors => show_part(&app, |s| &s.sensors, view::sensors)?,
        Command::Battery => show_part(&app, |s| &s.power, view::battery)?,
        Command::Storage => show_part(&app, |s| &s.storage, view::storage)?,
        Command::Processes { limit } => {
            let list: Vec<Process> = app.call(Request::Processes { limit }, QUICK)?;
            app.show(&list, |l| view::processes(l));
        }
        Command::Fan { command: FanCommand::Monitor { interval, samples } } => fan(&app, interval, samples)?,

        Command::Headless(start) => act(&app, Action::Headless, start.into())?,
        Command::Host { server, start } => act(&app, Action::Host { server }, start.into())?,
        Command::Work(start) => act(&app, Action::Work, start.into())?,
        Command::Play(start) => act(&app, Action::Play, start.into())?,
        Command::Desktop(start) => act(&app, Action::Desktop, start.into())?,
        Command::Mode { preset } => act(&app, preset.into(), FOLLOW)?,
        Command::Down { countdown, include_reused } => act(&app, Action::Down { countdown, include_reused }, FOLLOW)?,
        Command::Display { command } => remote::display(&app, command)?,
        Command::Recover { command: None } => remote::recover(&app)?,
        Command::Recover { command: Some(RecoverCommand::Test) } => act(&app, Action::RecoveryTest, FOLLOW)?,
        Command::Sleep => remote::sleep(&app)?,
        Command::Wake { command } => wake::run(&app, command)?,
        Command::Jobs { id } => flow::jobs(&app, id)?,
        Command::Logs { id, follow } => flow::logs(&app, id, follow)?,

        Command::Server { command } => remote::server(&app, command)?,
        Command::Mc { command } => remote::server(&app, command.into_server())?,
        Command::Net { command } => net::run(&app, command)?,
        Command::Agents { command } => remote::agents(&app, command)?,
        Command::T3 { command } => remote::t3(&app, command)?,
        Command::Games { all } => remote::games(&app, all)?,
        Command::Launch { appid } => remote::launch(&app, appid)?,
        Command::Stop { target } => match target.parse() {
            Ok(appid) => remote::stop(&app, appid)?,
            Err(_) => dev::stop(&app, &target)?,
        },
        Command::Control => {
            crate::platform::require_linux()?;
            crate::control::run(&Machine::real()?)?;
        }
        Command::Steam { command } => remote::steam(&app, command)?,
        Command::Saves { command } => remote::saves(&app, command)?,
        Command::Downloads => remote::downloads(&app)?,
        Command::Screenshots { limit } => remote::screenshots(&app, limit)?,
        Command::Proton { command } => remote::proton(&app, command)?,

        Command::Push { from, to } => dev::copy(&app, &from, &to, dev::Direction::Push)?,
        Command::Pull { from, to } => dev::copy(&app, &from, &to, dev::Direction::Pull)?,
        Command::Sync { profile, yes } => dev::sync(&app, &profile, yes)?,
        Command::Deploy { project, rollback: true, .. } => dev::rollback(&app, &project)?,
        Command::Deploy { project, watch: true, run, .. } => dev::watch(&app, &project, run)?,
        Command::Deploy { project, rev, run, .. } => dev::deploy(&app, &project, rev.as_deref(), run)?,
        Command::Releases { project } => dev::releases(&app, &project)?,
        Command::Run { target, place } => dev::run(&app, &target, place)?,
        Command::Benchmark { command: Some(command), .. } => dev::history(&app, command)?,
        Command::Benchmark { project, duration, place, .. } => {
            dev::benchmark(&app, &project.unwrap_or_default(), duration, place)?;
        }
        Command::Capture { directory } => dev::capture(&app, &directory)?,

        Command::Completions { shell } => {
            clap_complete::generate(shell, &mut Cli::command(), "deckctl", &mut std::io::stdout());
        }
        Command::Internal { command } => internal(&app, command)?,
    }
    Ok(ExitCode::SUCCESS)
}

impl From<Preset> for Action {
    fn from(preset: Preset) -> Self {
        match preset {
            Preset::Gaming => Action::Play,
            Preset::Server => Action::Host { server: "minecraft".into() },
            Preset::Development => Action::Work,
            Preset::Portable => Action::Portable,
            Preset::Media => Action::Media,
        }
    }
}

fn overview(app: &App) -> Result<Overview> {
    app.call(Request::Status, QUICK)
}

fn snapshot(app: &App) -> Result<Snapshot> {
    overview(app).map(|o| o.snapshot)
}

/// JSON gets only the requested part, people get its view.
fn show_part<T: serde::Serialize>(app: &App, part: fn(&Snapshot) -> &T, human: fn(&Snapshot) -> String) -> Result<()> {
    let snapshot = snapshot(app)?;
    app.show(part(&snapshot), |_| human(&snapshot));
    Ok(())
}

/// Replaces this process, so only errors return.
fn ssh(app: &App, command: &[String]) -> Error {
    let start = || -> Result<Error> {
        app.refuse_dry_run()?;
        let (name, host) = app.host()?;
        if host.local {
            return Err(Error::usage(format!("you are already on {name}")));
        }
        let ssh = Ssh::new(&host.ssh)?;
        let error =
            std::process::Command::new("ssh").args(ssh.options()).arg("--").arg(&ssh.target).args(command).exec();
        Ok(Error::io("ssh", error))
    };
    start().unwrap_or_else(|error| error)
}

fn top(app: &App, interval: u64) -> Result<()> {
    let name = app.host()?.0;
    loop {
        let overview = overview(app)?;
        let processes: Vec<Process> = app.call(Request::Processes { limit: 12 }, QUICK)?;
        if app.global.json {
            output::json(&json!({ "overview": overview, "processes": processes }));
        } else {
            let text = format!("\x1b[H\x1b[2J{}\n{}", view::overview(&name, &overview), view::processes(&processes));
            output::text(&text);
        }
        std::thread::sleep(Duration::from_secs(interval.max(1)));
    }
}

fn fan(app: &App, interval: u64, samples: Option<u64>) -> Result<()> {
    let mut taken = 0;
    loop {
        let s = snapshot(app)?;
        let sample = json!({ "at": s.taken_at, "fan": s.fan, "gpu": s.gpu.temperature, "apu_power": s.gpu.apu_power });
        app.show(&sample, |_| {
            format!(
                "{:>10}  gpu {:>8}  apu {:>8}\n",
                s.fan.to_string(),
                s.gpu.temperature.to_string(),
                s.gpu.apu_power.to_string()
            )
        });
        taken += 1;
        if samples.is_some_and(|limit| taken >= limit) {
            return Ok(());
        }
        std::thread::sleep(Duration::from_secs(interval.max(1)));
    }
}

fn internal(app: &App, command: InternalCommand) -> Result<()> {
    if matches!(command, InternalCommand::Job { .. } | InternalCommand::Restore { .. } | InternalCommand::Guard) {
        crate::platform::require_linux()?;
    }
    match command {
        InternalCommand::Rpc => crate::ops::serve_stdio(),
        InternalCommand::Selftest => {
            let identity = crate::telemetry::identity(&Machine::real()?);
            output::json(&json!({ "version": crate::VERSION, "identity": identity }));
            Ok(())
        }
        InternalCommand::MergeConfig => {
            let text = std::io::read_to_string(std::io::stdin()).map_err(|e| Error::io("stdin", e))?;
            let mut editor = Editor::open(&app.config_path)?;
            editor.merge(&text)?;
            editor.save(&app.config_path).map(drop)
        }
        InternalCommand::Teardown => {
            guard::teardown(&Machine::real()?, &app.config().unwrap_or_else(|_| Config::default()))
        }
        InternalCommand::Job { id } => jobs::execute(&Machine::real()?, &id, &app.config().unwrap_or_default()),
        InternalCommand::Restore { generation } => restore(&Machine::real()?, generation),
        InternalCommand::Guard => guard::run(&Machine::real()?),
        InternalCommand::Route => crate::gateway::serve(),
        InternalCommand::WakeRelay => wake::relay(app),
    }
}

/// The timer fires once, so this keeps trying until the screen is back.
fn restore(machine: &Machine, generation: u64) -> Result<()> {
    let mut result = screen::timed_restore(machine, generation);
    for _ in 0..5 {
        match &result {
            Ok(done) => {
                eprintln!("{}", if *done { "restored the screen" } else { "a newer request took over, nothing to do" });
                return Ok(());
            }
            Err(error) => eprintln!("restore failed, trying again: {error}"),
        }
        std::thread::sleep(Duration::from_secs(2));
        result = screen::light(machine).map(|_| true);
    }
    result.map(drop)
}
