//! Handlers that ask the Deck one question and show the answer.
use serde_json::{Value, json};

use super::app::{App, QUICK};
use super::args::{AgentsCommand, DisplayCommand, NetCommand, ProtonCommand, ServerCommand, T3Command};
use super::flow::{self, FOLLOW};
use super::view;
use crate::agents::{Admission, AgentStatus, t3::T3Status};
use crate::error::{Error, Result};
use crate::gateway;
use crate::modes::Action;
use crate::power::sleep::SleepReport;
use crate::protocol::{Check, Overview, Request, ServerStats};
use crate::services::State;
use crate::services::backup::{Backup, Restored};
use crate::steam::{self, App as Game, Launch, Proton};

pub fn sleep(app: &App) -> Result<()> {
    let report: SleepReport = app.call(Request::Sleep, QUICK)?;
    if !report.allowed {
        return Err(Error::refused(view::sleep(&report).trim().to_string()).hint("end the session with `deckctl down`"));
    }
    app.show(&report, view::sleep);
    Ok(())
}

pub fn display(app: &App, command: DisplayCommand) -> Result<()> {
    match command {
        DisplayCommand::On => {
            app.call::<Value>(Request::DisplayOn, QUICK)?;
            app.say("the screen is on");
        }
        DisplayCommand::Status => {
            let overview: Overview = app.call(Request::Status, QUICK)?;
            app.show(&overview.snapshot.displays, |v| view::displays(v));
        }
    }
    Ok(())
}

pub fn recover(app: &App) -> Result<()> {
    let steps: Value = app.call(Request::Recover, 90)?;
    app.show(&steps, view::result);
    Ok(())
}

pub fn server(app: &App, command: ServerCommand) -> Result<()> {
    match command {
        ServerCommand::Start { name } => flow::act(app, Action::ServerStart { server: name }, FOLLOW)?,
        ServerCommand::Stop { name, countdown } => {
            flow::act(app, Action::ServerStop { server: name, countdown }, FOLLOW)?
        }
        ServerCommand::Restart { name, countdown } => {
            flow::act(app, Action::ServerRestart { server: name, countdown }, FOLLOW)?;
        }
        ServerCommand::Backup { name } => flow::act(app, Action::Backup { server: name }, FOLLOW)?,
        ServerCommand::Status { name } => {
            let services = app.call::<Overview>(Request::Status, QUICK)?.services;
            let wanted: Vec<State> =
                services.into_iter().filter(|s| name.as_ref().is_none_or(|n| *n == s.name)).collect();
            if wanted.is_empty() {
                return Err(Error::not_found("no such server on the Deck"));
            }
            app.show(&wanted, |v| view::services(v));
        }
        ServerCommand::Logs { name, follow, lines } => {
            app.call::<Value>(
                Request::ServerLogs { server: name, follow, lines },
                if follow { 86_400 } else { QUICK },
            )?;
        }
        ServerCommand::Stats { name } => {
            let stats: ServerStats = app.call(Request::ServerStats { server: name }, QUICK)?;
            app.show(&stats, view::server_stats);
        }
        ServerCommand::Players { name } => {
            let stats: ServerStats = app.call(Request::ServerStats { server: name.clone() }, QUICK)?;
            let ping = stats
                .ping
                .ok_or_else(|| Error::unsupported(stats.problem.unwrap_or(format!("{name} is not running"))))?;
            app.show(&json!({ "players": ping.players, "list": stats.player_list }), |_| {
                format!("{}\n", stats.player_list.clone().unwrap_or(format!("{} online", ping.players.online)))
            });
        }
        ServerCommand::Backups { name } => {
            app.show(&app.call::<Vec<Backup>>(Request::Backups { server: name }, QUICK)?, |v| view::backups(v));
        }
        ServerCommand::Restore { name, id } => {
            let restored: Restored = app.call(Request::Restore { server: name, id }, 1800)?;
            app.show(&restored, view::restored);
        }
    }
    Ok(())
}

pub fn net(app: &App, command: NetCommand) -> Result<()> {
    let config = app.config()?;
    match command {
        NetCommand::Status => {
            let (name, host) = app.host()?;
            let overview: Overview = app.call(Request::Status, QUICK)?;
            let value =
                json!({ "gateway": host.gateway, "services": overview.services, "network": overview.snapshot.network });
            app.show(&value, |_| view::net(&name, host.gateway.as_deref(), &overview));
        }
        NetCommand::Test { address } => {
            let address = address
                .or_else(|| config.server.values().find_map(|s| s.public_address.clone()))
                .ok_or_else(|| Error::usage("which address? No server has a public_address"))?;
            let ping = gateway::external_check(&address)?;
            app.show(&ping, |p| {
                format!(
                    "{address} answers: {}, {} of {} players, {:.0} ms from here\n",
                    p.version, p.players.online, p.players.max, p.latency_ms
                )
            });
        }
        NetCommand::Expose { server } => {
            let service = config.server(&server)?;
            if app.global.dry_run {
                app.say(&format!("would open tcp {:?} udp {:?} for {server}", service.tcp, service.udp));
                return Ok(());
            }
            app.show(&gateway::expose(&config, &server, service)?, |r| {
                format!("open until {:?}, unless the Deck renews it\n", r.leases.get(&server))
            });
        }
        NetCommand::Hide { server } => {
            app.show(&gateway::hide(&config, &server)?, |_| format!("{server} is no longer public\n"));
        }
    }
    Ok(())
}

pub fn agents(app: &App, command: AgentsCommand) -> Result<()> {
    let admission = match command {
        AgentsCommand::Status => {
            app.show(&app.call::<AgentStatus>(Request::Agents, 30)?, view::agents);
            return Ok(());
        }
        AgentsCommand::Logs { unit, follow } => {
            return app
                .call::<Value>(Request::AgentLogs { unit, follow }, if follow { 86_400 } else { QUICK })
                .map(drop);
        }
        AgentsCommand::Deploy { directory, command } => {
            let key = flow::new_key()?;
            let unit: String = app.call(Request::AgentDeploy { key, directory, argv: command }, QUICK)?;
            app.show(&json!({ "unit": unit }), |_| format!("running as {unit}, see `deckctl agents logs {unit}`\n"));
            return Ok(());
        }
        AgentsCommand::Enable => Admission::Enabled,
        AgentsCommand::Disable => Admission::Disabled,
        AgentsCommand::Drain => Admission::Draining,
    };
    app.call::<Value>(Request::AgentAdmission { admission }, QUICK)?;
    app.show(&admission, |a| match a {
        Admission::Enabled => "accepting new jobs\n".into(),
        Admission::Draining => "running jobs finish, new ones are refused\n".into(),
        Admission::Disabled => "new jobs are refused\n".into(),
    });
    Ok(())
}

pub fn t3(app: &App, command: T3Command) -> Result<()> {
    match command {
        T3Command::Status => app.show(&app.call::<T3Status>(Request::T3Status, 30)?, |s| {
            format!("{} {}\n", s.version.as_deref().unwrap_or("not installed:"), s.detail)
        }),
        T3Command::Doctor => app.show(&app.call::<Vec<Check>>(Request::T3Doctor, 60)?, |c| view::checks(c)),
    }
    Ok(())
}

pub fn games(app: &App, all: bool) -> Result<()> {
    let mut games: Vec<Game> = app.call(Request::Apps, QUICK)?;
    games.retain(|game| all || !steam::is_tool(game));
    app.show(&games, |v| view::games(v));
    Ok(())
}

pub fn downloads(app: &App) -> Result<()> {
    let mut games: Vec<Game> = app.call(Request::Apps, QUICK)?;
    games.retain(|game| game.downloading || game.downloaded_bytes < game.to_download_bytes);
    app.show(&games, |v| view::downloads(v));
    Ok(())
}

pub fn launch(app: &App, appid: u64) -> Result<()> {
    let launch: Launch = app.call(Request::Launch { appid }, 90)?;
    app.show(&launch, |l| match (l.requested, l.running) {
        (_, true) => format!("{} is running\n", l.name),
        (_, false) => format!("Steam accepted the request, but {} has not started within 60 s\n", l.name),
    });
    if launch.running { Ok(()) } else { Err(Error::timeout("the game did not start")) }
}

pub fn stop(app: &App, appid: u64) -> Result<()> {
    if app.call::<bool>(Request::Quit { appid }, 40)? {
        app.say(&format!("app {appid} has quit"));
        return Ok(());
    }
    Err(Error::timeout(format!("app {appid} was asked to quit but still runs")))
}

pub fn screenshots(app: &App, limit: usize) -> Result<()> {
    app.show(&app.call::<Vec<String>>(Request::Screenshots { limit }, QUICK)?, |s| s.join("\n") + "\n");
    Ok(())
}

pub fn proton(app: &App, command: ProtonCommand) -> Result<()> {
    let (appid, logs) = match command {
        ProtonCommand::Prefix { appid } => (appid, false),
        ProtonCommand::Logs { appid } => (appid, true),
    };
    let proton: Proton = app.call(Request::Proton { appid }, QUICK)?;
    let wanted = if logs { &proton.log } else { &proton.prefix };
    let Some(path) = wanted else {
        return Err(if logs {
            Error::not_found(format!("no Proton log for {appid}"))
                .hint("set the launch options to PROTON_LOG=1 %command%")
        } else {
            Error::not_found(format!("{appid} has no Proton prefix"))
        });
    };
    app.show(&proton, |_| format!("{path}\n"));
    Ok(())
}
