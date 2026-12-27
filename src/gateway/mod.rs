//! Time-limited public routes. The Deck asks, the gateway decides from its own allowlist.
pub mod lease;

use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::config::Config;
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

/// Opens or extends the route. Without the next renewal it closes by itself.
pub fn renew(config: &Config, name: &str) -> Result<Reply> {
    request(config, &RouteRequest::Renew { route: name.into() })
}

pub fn release(config: &Config, name: &str) -> Result<Reply> {
    request(config, &RouteRequest::Release { route: name.into() })
}

/// What a player sees: real status requests to the public address.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PathTest {
    pub address: String,
    pub version: String,
    pub players: minecraft::Players,
    pub sent: u32,
    pub lost: u32,
    pub best_ms: f64,
    pub median_ms: f64,
    pub worst_ms: f64,
}

pub fn path_test(address: &str, count: u32) -> Result<PathTest> {
    let (host, port) = match address.rsplit_once(':') {
        Some((host, port)) => (host, port.parse().map_err(|_| Error::usage(format!("\"{port}\" is not a port")))?),
        None => (address, 25565),
    };
    let mut answers = Vec::new();
    let mut last_error = None;
    for attempt in 0..count.clamp(1, 100) {
        if attempt > 0 {
            std::thread::sleep(Duration::from_millis(200));
        }
        match minecraft::ping(host, port, Duration::from_secs(5)) {
            Ok(ping) => answers.push(ping),
            Err(error) => last_error = Some(error),
        }
    }
    let lost = count.clamp(1, 100) - answers.len() as u32;
    answers.sort_by(|a, b| a.latency_ms.total_cmp(&b.latency_ms));
    let (Some(best), Some(worst)) = (answers.first(), answers.last()) else {
        return Err(last_error.unwrap_or_else(|| Error::unreachable(format!("{address} does not answer"))));
    };
    Ok(PathTest {
        address: address.into(),
        version: best.version.clone(),
        players: best.players.clone(),
        sent: answers.len() as u32 + lost,
        lost,
        best_ms: best.latency_ms,
        median_ms: answers[answers.len() / 2].latency_ms,
        worst_ms: worst.latency_ms,
    })
}

/// Body of the restricted SSH command on the gateway.
pub fn serve() -> Result<()> {
    let text = std::io::read_to_string(std::io::stdin()).map_err(|e| Error::io("stdin", e))?;
    let reply = lease::Gateway::open(&RealRunner as &dyn Runner)?.handle(&serde_json::from_str(&text)?)?;
    println!("{}", serde_json::to_string(&reply)?);
    Ok(())
}
