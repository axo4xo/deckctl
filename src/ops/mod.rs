//! Operations as executed on the machine they affect, whether requested locally or over SSH.
pub mod doctor;
mod logs;

use std::io::{BufRead, Write};
use std::time::Duration;

use serde::Serialize;
use serde_json::Value;

use crate::config::Config;
use crate::error::{Error, Result};
use crate::modes::{actions, jobs, screen, state};
use crate::platform::Machine;
use crate::power::{display, sleep};
use crate::protocol::{Envelope, Event, Frame, Hello, Overview, PROTOCOL, Request, ServerStats};
use crate::services::{Service, backup};
use crate::transport::OnEvent;
use crate::{agents, containers, control, deploy, gateway, steam, telemetry, wake};

pub struct Context {
    pub machine: Machine,
    pub config: Config,
}

impl Context {
    /// A missing or broken config must not block status or recovery, so fall back to an empty one.
    pub fn real() -> Result<Self> {
        Ok(Self { machine: Machine::real()?, config: Config::load_default().unwrap_or_default() })
    }

    fn service<'a>(&'a self, name: &'a str) -> Result<Service<'a>> {
        Ok(Service::new(&self.machine, name, self.config.server(name)?))
    }
}

pub fn handle(context: &Context, envelope: &Envelope, on_event: OnEvent) -> Result<Value> {
    envelope.check_version()?;
    let Context { machine, config } = context;
    let dry_run = envelope.dry_run;
    if dry_run && !supports_dry_run(&envelope.request) {
        return Err(Error::usage("this command has no dry run, nothing was changed"));
    }
    match &envelope.request {
        Request::Hello => json(Hello {
            version: crate::VERSION.into(),
            commit: crate::COMMIT.into(),
            protocol: PROTOCOL,
            identity: telemetry::identity(machine),
        }),
        Request::Status => json(overview(context)),
        Request::Doctor => json(doctor::run(context)),
        Request::Processes { limit } => {
            json(telemetry::processes(machine, (*limit).min(200), Duration::from_millis(500)))
        }
        Request::Submit { key, action } => json(jobs::submit(machine, key, action.clone())?),
        Request::Jobs => json(jobs::list(machine)),
        Request::Job { id } => json(jobs::get(machine, id)?),
        Request::Follow { id } => json(jobs::follow(machine, id, on_event)?),
        Request::DisplayOn => json(screen::light(machine)?),
        Request::Recover => actions::recover(machine),
        Request::Sleep => json(sleep::sleep(machine, dry_run)?),
        Request::SuspendCount => json(sleep::suspend_count(machine)?),
        Request::WakeInspect => json(wake::inspect(machine)),
        Request::WakeSetup { interface, reconnect } => {
            json(wake::inspect::setup(machine, interface.as_deref(), *reconnect, dry_run)?)
        }
        Request::WakeRestore => json(wake::inspect::restore(machine)?),
        Request::GatewayKey => json(gateway::public_key(machine)?),
        Request::Leases => json(gateway::leases(config)?),
        Request::ServerLogs { server, follow, lines } => {
            logs::stream(context.service(server)?.log_command(*follow, *lines), on_event).and_then(json)
        }
        Request::ServerStats { server } => json(server_stats(&context.service(server)?)),
        Request::Backups { server } => json(backup::list_all(machine, server)),
        Request::Restore { server, id } => json(backup::restore(&context.service(server)?, id.as_deref())?),
        Request::Agents => json(agents::status(machine, config)?),
        Request::AgentAdmission { admission } => json(agents::set_admission(machine, *admission)?),
        Request::AgentDeploy { key, directory, argv } => json(agents::deploy(machine, config, key, directory, argv)?),
        Request::AgentLogs { unit, follow } => {
            logs::stream(agents::log_command(unit, *follow)?, on_event).and_then(json)
        }
        Request::T3Status => json(agents::t3::status(machine)),
        Request::T3Doctor => json(agents::t3::doctor(machine)),
        Request::Apps => json(steam::apps(machine)?),
        Request::Launch { appid } => json(steam::launch(machine, *appid, Duration::from_secs(60))?),
        Request::Quit { appid } => json(steam::stop(machine, *appid, Duration::from_secs(20))?),
        Request::Screenshots { limit } => json(steam::screenshots(machine, *limit)),
        Request::Proton { appid } => json(steam::proton(machine, *appid)?),
        Request::ControlInstall => json(control::install(machine)?),
        Request::Shortcuts => json(steam::shortcuts(machine)),
        Request::SteamAdd { project } => json(deploy::run::add_to_steam(machine, project)?),
        Request::SaveBackup { appid } => json(steam::saves::backup(machine, *appid)?),
        Request::SaveBackups { appid } => json(steam::saves::list_all(machine, *appid)),
        Request::SaveRestore { appid, id, accept_cloud } => {
            json(steam::saves::restore(machine, *appid, id, *accept_cloud)?)
        }
        Request::Capture => json(display::capture(machine)?),
        Request::Containers => json(containers::open(machine)?),
        Request::ReleasePrepare { release } => json(deploy::release::prepare(machine, release)?),
        Request::ReleaseActivate { release, keep } => json(deploy::release::activate(machine, release, *keep)?),
        Request::ReleaseRollback { project } => json(deploy::release::rollback(machine, project)?),
        Request::Releases { project } => json(deploy::release::list_all(machine, project)?),
        Request::Run { project, place } => json(deploy::run::start(machine, project, *place)?),
        Request::RunStop { project } => json(deploy::run::stop(machine, project)?),
        Request::RunLogs { project, follow, lines } => {
            logs::stream(deploy::run::log_command(project, *follow, *lines)?, on_event).and_then(json)
        }
    }
}

/// Requests that only read, or that can describe their change without making it.
fn supports_dry_run(request: &Request) -> bool {
    !matches!(
        request,
        Request::Submit { .. }
            | Request::DisplayOn
            | Request::Recover
            | Request::WakeRestore
            | Request::GatewayKey
            | Request::Restore { .. }
            | Request::AgentAdmission { .. }
            | Request::AgentDeploy { .. }
            | Request::Launch { .. }
            | Request::Quit { .. }
            | Request::ControlInstall
            | Request::SteamAdd { .. }
            | Request::SaveBackup { .. }
            | Request::SaveRestore { .. }
            | Request::Capture
            | Request::Containers
            | Request::ReleasePrepare { .. }
            | Request::ReleaseActivate { .. }
            | Request::ReleaseRollback { .. }
            | Request::Run { .. }
            | Request::RunStop { .. }
    )
}

fn overview(context: &Context) -> Overview {
    let Context { machine, config } = context;
    Overview {
        snapshot: telemetry::gather(machine),
        session: state::load(machine),
        services: config.server.iter().map(|(name, server)| Service::new(machine, name, server).state()).collect(),
        active_jobs: jobs::list(machine).into_iter().filter(|j| j.status.is_active()).collect(),
    }
}

fn server_stats(service: &Service) -> ServerStats {
    let state = service.state();
    let problem = match service.require_minecraft() {
        Err(error) => Some(error.message),
        Ok(()) if state.active != "active" => Some(format!("{} is not running", service.name)),
        Ok(()) => None,
    };
    if problem.is_some() {
        return ServerStats { state, ping: None, ticks: None, player_list: None, problem };
    }
    let ping = service.ping();
    ServerStats {
        state,
        ticks: service.rcon("tick query").ok(),
        player_list: service.rcon("list").ok(),
        problem: ping.as_ref().err().map(|e| e.message.clone()),
        ping: ping.ok(),
    }
}

fn json(value: impl Serialize) -> Result<Value> {
    Ok(serde_json::to_value(value)?)
}

/// `deckctl internal rpc`: one request line on stdin, frames on stdout.
pub fn serve_stdio() -> Result<()> {
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line).map_err(|e| Error::io("stdin", e))?;
    let answer = serde_json::from_str::<Envelope>(&line).map_err(Into::into).and_then(|envelope| {
        if envelope.request.is_stream() {
            std::thread::spawn(exit_with_client);
        }
        handle(&Context::real()?, &envelope, &mut |event: Event| send(&Frame::Event { event }))
    });
    send(&match answer {
        Ok(data) => Frame::Done { data },
        Err(error) => Frame::Failed { error },
    });
    Ok(())
}

/// Streams only show something. When the client's end of stdin closes, nobody is watching.
fn exit_with_client() {
    let _ = std::io::copy(&mut std::io::stdin(), &mut std::io::sink());
    logs::stop_child();
    std::process::exit(0);
}

/// A vanished client is not an error, the accepted work continues without it.
fn send(frame: &Frame) {
    if let Ok(mut line) = serde_json::to_vec(frame) {
        line.push(b'\n');
        let mut stdout = std::io::stdout().lock();
        let _ = stdout.write_all(&line).and_then(|()| stdout.flush());
    }
}
