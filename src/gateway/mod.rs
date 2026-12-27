//! Time-limited public routes. The Deck asks, the gateway decides from its own allowlist.
pub mod lease;

use std::io::Read;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::config::Config;
use crate::error::{Error, Result};
use crate::platform::{Cmd, Machine, RealRunner};
use crate::services::minecraft;
use crate::transport::Ssh;
use lease::{Reply, RouteRequest};

/// A key that can do nothing but renew and release predefined routes.
const KEY: &str = ".ssh/deckctl_gateway";
/// Name of the lock on the Deck that keeps a renewal from overtaking a release.
pub const LOCK: &str = "routes";
pub const SETUP: &str = include_str!("../../deploy/gateway/setup.sh");

/// Public half of the Deck's gateway key. Creates the pair on first use, the private half never leaves.
pub fn public_key(machine: &Machine) -> Result<String> {
    let key = machine.home.join(KEY);
    let public = key.with_extension("pub");
    if !public.exists() {
        let path = key.to_string_lossy();
        machine
            .check(Cmd::new("ssh-keygen", ["-q", "-t", "ed25519", "-N", "", "-C", "deckctl-gateway", "-f", &path]))?;
    }
    std::fs::read_to_string(&public).map(|t| t.trim().to_string()).map_err(|e| Error::io(public.display(), e))
}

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

pub fn leases(config: &Config) -> Result<Reply> {
    request(config, &RouteRequest::Status)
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

/// Body of the restricted SSH command on the gateway. Its lease timer sends `Status` the same way.
pub fn serve() -> Result<()> {
    let mut text = String::new();
    std::io::stdin().take(4096).read_to_string(&mut text).map_err(|e| Error::io("stdin", e))?;
    let request = serde_json::from_str(&text)?;
    // The timer and the Deck may arrive together, and both rewrite the lease file.
    let lock = std::fs::File::create("/var/lib/deckctl/lock").map_err(|e| Error::io("/var/lib/deckctl/lock", e))?;
    lock.lock().map_err(|e| Error::io("lease lock", e))?;
    let reply = lease::Gateway::open(&RealRunner).handle(&request)?;
    println!("{}", serde_json::to_string(&reply)?);
    Ok(())
}
