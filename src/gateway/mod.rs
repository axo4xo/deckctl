//! Time-limited public routes. The Deck asks, the gateway decides from its own allowlist.
pub mod lease;

use std::time::Duration;

use crate::config::{Config, ServerConfig};
use crate::error::{Error, Result};
use crate::platform::{RealRunner, Runner};
use crate::services::minecraft;
use crate::transport::Ssh;
use lease::{Reply, RouteRequest};

/// A key that can do nothing but renew and release predefined routes.
const KEY: &str = ".ssh/deckctl_gateway";

fn gateway(config: &Config) -> Result<&str> {
    config.host.values().find_map(|h| h.gateway.as_deref()).ok_or_else(|| {
        Error::unsupported("no gateway is configured, so nothing was made public")
            .hint("deckctl connect <name> --gateway <user@host>")
    })
}

fn request(config: &Config, request: &RouteRequest) -> Result<Reply> {
    let ssh = Ssh::with_identity(gateway(config)?, &crate::paths::home()?.join(KEY))?;
    let cmd = ssh.cmd(&["route"])?.stdin(serde_json::to_vec(request)?).timeout(20);
    let output = ssh.run(&cmd)?;
    if !output.ok() {
        return Err(Error::command(format!("the gateway refused: {}", output.stderr.trim())));
    }
    Ok(serde_json::from_str(&output.stdout)?)
}

/// Opens or extends the route. Call it again before the lease ends, or it closes by itself.
pub fn expose(config: &Config, name: &str, _server: &ServerConfig) -> Result<Reply> {
    request(config, &RouteRequest::Renew { route: name.into() })
}

pub fn hide(config: &Config, name: &str) -> Result<Reply> {
    request(config, &RouteRequest::Release { route: name.into() })
}

/// Checks a public address the way a player reaches it.
pub fn external_check(address: &str) -> Result<minecraft::Ping> {
    let (host, port) = match address.rsplit_once(':') {
        Some((host, port)) => (host, port.parse().map_err(|_| Error::usage(format!("\"{port}\" is not a port")))?),
        None => (address, 25565),
    };
    minecraft::ping(host, port, Duration::from_secs(8))
}

/// Body of the restricted SSH command on the gateway.
pub fn serve() -> Result<()> {
    let text = std::io::read_to_string(std::io::stdin()).map_err(|e| Error::io("stdin", e))?;
    let reply = lease::Gateway::open(&RealRunner as &dyn Runner)?.handle(&serde_json::from_str(&text)?)?;
    println!("{}", serde_json::to_string(&reply)?);
    Ok(())
}
