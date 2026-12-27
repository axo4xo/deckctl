use std::os::unix::process::CommandExt;
use std::process::ExitCode;
use std::time::Duration;

use clap::CommandFactory;
use serde_json::json;

use super::app::App;
use super::args::{Cli, Command, FanCommand, InternalCommand};
use super::{output, view};
use crate::config::Editor;
use crate::error::{Error, Result};
use crate::protocol::{Check, Hello, Outcome, Request};
use crate::setup;
use crate::telemetry::{Process, Snapshot};
use crate::transport::Ssh;

const QUICK: u64 = 20;

pub fn run(cli: Cli) -> Result<ExitCode> {
    let app = App::new(cli.global)?;
    match cli.command {
        Command::Version => version(&app)?,
        Command::Init => init(&app)?,
        Command::Connect { name, ssh, gateway } => connect(&app, &name, ssh.as_deref(), gateway.as_deref())?,
        Command::Bootstrap { rollback: true, .. } => {
            let message = setup::rollback(&app.host()?.1)?;
            app.show(&message, |m| format!("{m}\n"));
        }
        Command::Bootstrap { binary, linger, .. } => bootstrap(&app, binary, linger)?,
        Command::Uninstall { purge } => uninstall(&app, purge)?,
        Command::Status => {
            let name = app.host()?.0;
            app.show(&snapshot(&app)?, |s| view::status(&name, s));
        }
        Command::Doctor => return doctor(&app),
        Command::Ssh { command } => return Err(ssh(&app, &command)),
        Command::Top { interval } => top(&app, interval)?,
        Command::Sensors => show_part(&app, |s| &s.sensors, view::sensors)?,
        Command::Battery => show_part(&app, |s| &s.power, view::battery)?,
        Command::Storage => show_part(&app, |s| &s.storage, view::storage)?,
        Command::Processes { limit } => {
            let list: Vec<Process> = app.call(Request::Processes { limit }, QUICK)?;
            app.show(&list, view::processes);
        }
        Command::Fan { command: FanCommand::Monitor { interval, samples } } => fan(&app, interval, samples)?,
        Command::Completions { shell } => {
            clap_complete::generate(shell, &mut Cli::command(), "deckctl", &mut std::io::stdout());
        }
        Command::Internal { command } => internal(&app, command)?,
    }
    Ok(ExitCode::SUCCESS)
}

fn snapshot(app: &App) -> Result<Snapshot> {
    app.call(Request::Status, QUICK)
}

/// JSON gets only the requested part, people get its view.
fn show_part<T: serde::Serialize>(app: &App, part: fn(&Snapshot) -> &T, human: fn(&Snapshot) -> String) -> Result<()> {
    let snapshot = snapshot(app)?;
    app.show(part(&snapshot), |_| human(&snapshot));
    Ok(())
}

fn version(app: &App) -> Result<()> {
    let host = app.host().ok().filter(|(_, host)| !host.local && host.binary.is_some());
    let remote = host.map(|(name, _)| (name, app.call::<Hello>(Request::Hello, QUICK)));
    let value = json!({
        "version": crate::VERSION,
        "commit": crate::COMMIT,
        "protocol": crate::protocol::PROTOCOL,
        "host": remote.as_ref().map(|(name, hello)| match hello {
            Ok(hello) => json!({ "name": name, "version": hello.version, "commit": hello.commit, "protocol": hello.protocol }),
            Err(error) => json!({ "name": name, "error": error }),
        }),
    });
    app.show(&value, |_| {
        let mut text = format!("deckctl {} ({})\n", crate::VERSION, crate::COMMIT);
        match &remote {
            Some((name, Ok(hello))) => text += &format!("{name}: {} ({})\n", hello.version, hello.commit),
            Some((name, Err(error))) => text += &format!("{name}: {error}\n"),
            None => {}
        }
        text
    });
    Ok(())
}

fn init(app: &App) -> Result<()> {
    let created = setup::init(&app.config_path, app.global.dry_run)?;
    let path = app.config_path.display().to_string();
    app.show(&json!({ "path": path, "created": created }), |_| {
        let state = match (created, app.global.dry_run) {
            (true, true) => "would create",
            (true, false) => "created",
            (false, _) => "already valid:",
        };
        format!("{state} {path}\n")
    });
    Ok(())
}

fn connect(app: &App, name: &str, ssh: Option<&str>, gateway: Option<&str>) -> Result<()> {
    let facts = setup::connect(&app.config_path, name, ssh, gateway, app.global.dry_run)?;
    app.show(&facts, |facts| {
        let next = if facts.get("deckctl").is_some_and(|v| !v.is_empty()) { "deckctl status" } else { "deckctl bootstrap" };
        format!("{name} answered and is the machine now saved in your config.\n{}next: {next}\n", view::facts(facts))
    });
    Ok(())
}

fn bootstrap(app: &App, binary: Option<std::path::PathBuf>, linger: bool) -> Result<()> {
    let config = app.config()?;
    let (name, host) = app.host()?;
    let request = setup::Bootstrap {
        config_path: &app.config_path,
        config: &config,
        name: &name,
        host: &host,
        binary,
        linger,
        dry_run: app.global.dry_run,
    };
    let plan = setup::bootstrap(&request, &mut output::progress)?;
    if plan.applied {
        let hello: Hello = app.call(Request::Hello, QUICK)?;
        if hello.version != crate::VERSION {
            return Err(Error::protocol(format!("{name} still answers with version {}", hello.version)));
        }
    }
    app.show(&plan, |plan| {
        let verb = match (plan.applied, plan.already_installed) {
            (false, true) => "already installed, nothing to upload:",
            (false, false) => "would install",
            (true, true) => "already up to date:",
            (true, false) => "installed",
        };
        let mut text = format!("{verb} {} as {name}:{}\n", plan.release, plan.binary);
        if let Some(previous) = &plan.previous {
            text += &format!("rollback target: {previous}\n");
        }
        if let Some(linger) = &plan.linger {
            text += &format!("{linger}\n");
        }
        text
    });
    Ok(())
}

fn uninstall(app: &App, purge: bool) -> Result<()> {
    let (name, host) = app.host()?;
    if app.global.dry_run {
        app.show(&json!({ "host": name, "purge": purge }), |_| format!("would remove deckctl from {name}\n"));
        return Ok(());
    }
    let message = setup::uninstall(&host, purge)?;
    app.show(&message, |m| format!("{name}: {m}\n"));
    Ok(())
}

/// Checks this machine first, then asks the host about itself.
fn doctor(app: &App) -> Result<ExitCode> {
    let mut checks = Vec::new();
    let (name, host) = app.host()?;
    checks.push(Check::new("config", Outcome::Ok, app.config_path.display().to_string()));
    if host.local {
        checks.extend(app.call::<Vec<Check>>(Request::Doctor, 30)?);
    } else {
        match app.call::<Hello>(Request::Hello, QUICK) {
            Ok(hello) => {
                checks.push(Check::new("ssh", Outcome::Ok, format!("{name} answers as {}", host.ssh)));
                checks.push(identity(&host.identity, &hello));
                checks.push(if hello.version == crate::VERSION && hello.commit == crate::COMMIT {
                    Check::new("version", Outcome::Ok, format!("both run {} ({})", hello.version, hello.commit))
                } else {
                    Check::new("version", Outcome::Warn, format!("here {}, there {}", crate::COMMIT, hello.commit))
                        .fix("deckctl bootstrap")
                });
                checks.extend(app.call::<Vec<Check>>(Request::Doctor, 30)?);
            }
            Err(error) => {
                let mut check = Check::new("ssh", Outcome::Fail, error.message);
                check.fix = error.hint;
                checks.push(check);
            }
        }
    }
    let failed = checks.iter().any(|c| c.outcome == Outcome::Fail);
    app.show(&checks, view::checks);
    Ok(if failed { ExitCode::FAILURE } else { ExitCode::SUCCESS })
}

fn identity(expected: &Option<String>, hello: &Hello) -> Check {
    match expected {
        Some(expected) if *expected == hello.identity.machine => {
            Check::new("identity", Outcome::Ok, format!("{} is the connected machine", hello.identity.hostname))
        }
        Some(_) => Check::new("identity", Outcome::Fail, "this is a different machine than the connected one"),
        None => Check::new("identity", Outcome::Warn, "no saved identity").fix("deckctl connect <name>"),
    }
}

/// Replaces this process, so only errors return.
fn ssh(app: &App, command: &[String]) -> Error {
    let start = || -> Result<Error> {
        let (name, host) = app.host()?;
        if host.local {
            return Err(Error::usage(format!("you are already on {name}")));
        }
        let ssh = Ssh::new(&host.ssh)?;
        let error = std::process::Command::new("ssh").args(ssh.options()).arg("--").arg(&ssh.target).args(command).exec();
        Ok(Error::io("ssh", error))
    };
    start().unwrap_or_else(|error| error)
}

fn top(app: &App, interval: u64) -> Result<()> {
    let name = app.host()?.0;
    loop {
        let snapshot = snapshot(app)?;
        let processes: Vec<Process> = app.call(Request::Processes { limit: 12 }, QUICK)?;
        if app.global.json {
            output::json(&json!({ "snapshot": snapshot, "processes": processes }));
        } else {
            let text = format!("\x1b[H\x1b[2J{}\n{}", view::status(&name, &snapshot), view::processes(&processes));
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
        app.show(&sample, |_| format!("{:>10}  gpu {:>8}  apu {:>8}\n", s.fan.to_string(), s.gpu.temperature.to_string(), s.gpu.apu_power.to_string()));
        taken += 1;
        if samples.is_some_and(|limit| taken >= limit) {
            return Ok(());
        }
        std::thread::sleep(Duration::from_secs(interval.max(1)));
    }
}

fn internal(app: &App, command: InternalCommand) -> Result<()> {
    match command {
        InternalCommand::Rpc => crate::ops::serve_stdio(),
        InternalCommand::Selftest => {
            let machine = crate::platform::Machine::real()?;
            output::json(&json!({ "version": crate::VERSION, "identity": crate::telemetry::identity(&machine) }));
            Ok(())
        }
        InternalCommand::MergeConfig => {
            let text = std::io::read_to_string(std::io::stdin()).map_err(|e| Error::io("stdin", e))?;
            let mut editor = Editor::open(&app.config_path)?;
            editor.merge(&text)?;
            editor.save(&app.config_path).map(drop)
        }
        InternalCommand::Teardown => Ok(()),
    }
}
