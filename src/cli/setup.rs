//! Installing deckctl and checking the installation.
use std::process::ExitCode;

use serde_json::json;

use super::app::{App, QUICK};
use super::{output, view};
use crate::error::{Error, Result};
use crate::protocol::{Check, Hello, Outcome, Request};
use crate::setup;

pub fn version(app: &App) -> Result<()> {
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

pub fn init(app: &App) -> Result<()> {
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

pub fn connect(app: &App, name: &str, ssh: Option<&str>, gateway: Option<&str>) -> Result<()> {
    let facts = setup::connect(&app.config_path, name, ssh, gateway, app.global.dry_run)?;
    app.show(&facts, |facts| {
        let next =
            if facts.get("deckctl").is_some_and(|v| !v.is_empty()) { "deckctl status" } else { "deckctl bootstrap" };
        format!("{name} answered and is the machine now saved in your config.\n{}next: {next}\n", view::facts(facts))
    });
    Ok(())
}

pub fn bootstrap(app: &App, binary: Option<std::path::PathBuf>, linger: bool) -> Result<()> {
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
            (true, true) => "nothing to upload, active:",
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

pub fn uninstall(app: &App, purge: bool) -> Result<()> {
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
pub fn doctor(app: &App) -> Result<ExitCode> {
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
    app.show(&checks, |v| view::checks(v));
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
