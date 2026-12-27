//! Public routes: what is open, what a player sees, and how to prepare a gateway.
use std::fmt::Write;
use std::path::Path;

use serde_json::json;

use super::app::{App, QUICK};
use super::args::NetCommand;
use super::flow::{self, FOLLOW};
use super::view::row;
use crate::config::Config;
use crate::error::{Error, Result};
use crate::gateway::{self, lease::Reply};
use crate::modes::Action;
use crate::protocol::{Overview, Request};
use crate::{paths, store};

pub fn run(app: &App, command: NetCommand) -> Result<()> {
    let config = app.config()?;
    match command {
        NetCommand::Status => {
            let (name, host) = app.host()?;
            let overview: Overview = app.call(Request::Status, QUICK)?;
            let leases = host.gateway.is_some().then(|| app.call::<Reply>(Request::Leases, 30));
            let value = json!({
                "gateway": host.gateway,
                "open_routes": leases.as_ref().and_then(|l| l.as_ref().ok()).map(|l| &l.leases),
                "gateway_problem": leases.as_ref().and_then(|l| l.as_ref().err()).map(|e| &e.message),
                "services": overview.services,
                "network": overview.snapshot.network,
            });
            app.show(&value, |_| status_text(&name, host.gateway.as_deref(), leases.as_ref(), &overview));
        }
        NetCommand::Setup => setup(app, &config)?,
        NetCommand::Test { address, count } => {
            let address = address
                .or_else(|| config.server.values().find_map(|s| s.public_address.clone()))
                .ok_or_else(|| Error::usage("which address? No server has a public_address"))?;
            let test = gateway::path_test(&address, count)?;
            app.show(&test, |t| {
                format!(
                    "{address} answers from here: {}, {} of {} players\n  \
                     {:.0} ms median, {:.0} best, {:.0} worst, {} of {} requests lost\n",
                    t.version, t.players.online, t.players.max, t.median_ms, t.best_ms, t.worst_ms, t.lost, t.sent
                )
            });
        }
        NetCommand::Expose { server } => {
            let service = config.server(&server)?;
            if app.global.dry_run {
                app.say(&format!("would open tcp {:?} udp {:?} for {server}", service.tcp, service.udp));
                return Ok(());
            }
            flow::act(app, Action::Expose { server }, FOLLOW)?;
        }
        NetCommand::Hide { server } => flow::act(app, Action::Hide { server }, FOLLOW)?,
    }
    Ok(())
}

/// Prepares everything on this side. The change on the gateway stays with its administrator.
fn setup(app: &App, config: &Config) -> Result<()> {
    let (name, host) = app.host()?;
    let gateway = host.gateway.ok_or_else(|| {
        Error::config("no gateway is configured")
            .hint(format!("deckctl connect {name} --gateway deckctl-gw@<public address>"))
    })?;
    let key: String = app.call(Request::GatewayKey, QUICK)?;
    let overview: Overview = app.call(Request::Status, QUICK)?;
    // The gateway should reach the Deck through the private network, never through the home router.
    let private =
        overview.snapshot.network.iter().find(|i| i.name.starts_with("tailscale") || i.name.starts_with("wg"));
    let deck = private
        .and_then(|i| i.addresses.first())
        .and_then(|a| a.split('/').next())
        .ok_or_else(|| Error::unsupported("the Deck has no Tailscale or WireGuard address"))?;
    let script = paths::data_dir()?.join("gateway-setup.sh");
    store::write_atomic(&script, gateway::SETUP.as_bytes())?;
    let ports: Vec<(&String, u16)> =
        config.server.iter().filter(|(_, s)| s.public).flat_map(|(n, s)| s.tcp.iter().map(move |p| (n, *p))).collect();
    let value = json!({ "gateway": gateway, "key": key, "script": script, "deck": deck, "tcp": ports });
    app.show(&value, |_| setup_text(&gateway, &key, &script, deck, &ports));
    Ok(())
}

fn status_text(name: &str, gateway: Option<&str>, leases: Option<&Result<Reply>>, o: &Overview) -> String {
    let mut out = String::new();
    row(&mut out, "gateway", gateway.unwrap_or("none configured, deckctl opens nothing"));
    match leases {
        Some(Ok(reply)) if reply.leases.is_empty() => row(&mut out, "open routes", "none"),
        Some(Ok(reply)) => {
            for (route, end) in &reply.leases {
                let left = (end - crate::store::now()).max(0);
                row(&mut out, "open route", format!("{route}, closes in {left} s unless renewed"));
            }
        }
        Some(Err(error)) => row(&mut out, "open routes", format!("unknown, {}", error.message)),
        None => {}
    }
    for interface in o.snapshot.network.iter().filter(|i| !i.addresses.is_empty()) {
        row(&mut out, &interface.name, interface.addresses.join(", "));
    }
    for s in &o.services {
        row(
            &mut out,
            &s.name,
            format!(
                "tcp {:?} udp {:?}, {}",
                s.tcp,
                s.udp,
                match (s.public, &s.public_address) {
                    (true, _) => "public through deckctl's gateway".to_string(),
                    (false, Some(address)) => format!("reachable at {address} through a route deckctl does not manage"),
                    (false, None) => "private".to_string(),
                }
            ),
        );
    }
    let _ = writeln!(out, "  {name} itself needs no open port on your router");
    out
}

fn setup_text(gateway: &str, key: &str, script: &Path, deck: &str, ports: &[(&String, u16)]) -> String {
    let folder = script.parent().unwrap_or(script).display();
    let host = gateway.rsplit('@').next().unwrap_or(gateway);
    let mut out = format!(
        "Nothing was changed on {host}. Its administrator runs this once:\n\n  \
         scp {folder}/x86_64-unknown-linux-gnu/deckctl {} ADMIN@{host}:\n  \
         ssh -t ADMIN@{host} 'sudo bash gateway-setup.sh install \"{key}\"'\n",
        script.display()
    );
    for (server, port) in ports {
        let _ = writeln!(out, "  ssh -t ADMIN@{host} 'sudo bash gateway-setup.sh route {server} {port} {deck}:{port}'");
    }
    let _ = match ports {
        [] => writeln!(out, "\nNo server has public = true, so no port would open."),
        ports => {
            let list: Vec<String> = ports.iter().map(|(server, port)| format!("tcp {port} for {server}")).collect();
            writeln!(out, "\nThese ports become public while the Deck renews them: {}", list.join(", "))
        }
    };
    let _ = writeln!(
        out,
        "Then trust the gateway's host key once from the Deck and compare its fingerprint:\n  \
         deckctl ssh\n  ssh -i ~/.ssh/deckctl_gateway {gateway}"
    );
    out
}
