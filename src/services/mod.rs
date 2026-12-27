//! Declarative services on top of systemd user units.
pub mod backup;
pub mod minecraft;
mod unit;

use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

pub use minecraft::Players;

use crate::config::{ServerConfig, ServerKind};
use crate::error::{Error, Result};
use crate::platform::{Cmd, Machine, properties};
use crate::telemetry::Metric;

pub struct Service<'a> {
    pub machine: &'a Machine,
    pub name: &'a str,
    pub config: &'a ServerConfig,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct State {
    pub name: String,
    pub unit: String,
    /// The unit existed before deckctl and is never rewritten.
    pub adopted: bool,
    pub active: String,
    pub pid: Option<u32>,
    pub restarts: u32,
    pub memory: Metric,
    pub public: bool,
    /// Address players use, whoever set up the route behind it.
    #[serde(default)]
    pub public_address: Option<String>,
    pub tcp: Vec<u16>,
    pub udp: Vec<u16>,
}

impl<'a> Service<'a> {
    pub fn new(machine: &'a Machine, name: &'a str, config: &'a ServerConfig) -> Self {
        Self { machine, name, config }
    }

    pub fn unit(&self) -> String {
        self.config.unit.clone().unwrap_or_else(|| format!("deckctl-svc-{}.service", self.name))
    }

    pub fn directory(&self) -> PathBuf {
        self.machine.expand(&self.config.directory)
    }

    pub fn state(&self) -> State {
        let unit = self.unit();
        let args = ["show", "-p", "ActiveState", "-p", "MainPID", "-p", "NRestarts", "-p", "MemoryCurrent", &unit];
        let output = self.machine.check(self.machine.user_systemctl(args)).unwrap_or_default();
        let show = properties(&output);
        State {
            active: show.get("ActiveState").unwrap_or(&"unknown").to_string(),
            pid: show.get("MainPID").and_then(|v| v.parse().ok()).filter(|pid| *pid > 0),
            restarts: show.get("NRestarts").and_then(|v| v.parse().ok()).unwrap_or(0),
            memory: Metric::from(
                show.get("MemoryCurrent").and_then(|v| v.parse::<f64>().ok()).map(|b| b / f64::from(1 << 20)),
                "MiB",
                "not running",
            ),
            name: self.name.into(),
            adopted: self.config.unit.is_some(),
            public: self.config.public,
            public_address: self.config.public_address.clone(),
            tcp: self.config.tcp.clone(),
            udp: self.config.udp.clone(),
            unit,
        }
    }

    pub fn is_active(&self) -> bool {
        matches!(self.state().active.as_str(), "active" | "activating" | "reloading")
    }

    pub fn start(&self) -> Result<()> {
        if self.config.unit.is_none() {
            unit::install(self)?;
        }
        let unit = self.unit();
        // A unit that failed earlier would otherwise keep its start limit.
        let _ = self.machine.run(self.machine.user_systemctl(["reset-failed", &unit]));
        self.machine.check(self.machine.user_systemctl(["start", &unit]).timeout(60)).map(drop)
    }

    /// Minecraft saves first. systemd then stops the unit with its own timeout.
    pub fn stop(&self) -> Result<()> {
        if self.config.kind == ServerKind::MinecraftJava {
            // A server without RCON still saves when it receives SIGTERM.
            let _ = self.rcon("save-all flush");
        }
        self.machine.check(self.machine.user_systemctl(["stop", &self.unit()]).timeout(180)).map(drop)
    }

    pub fn rcon(&self, command: &str) -> Result<String> {
        minecraft::Rcon::open(&self.directory())?.command(command)
    }

    fn port(&self) -> Result<u16> {
        self.config.tcp.first().copied().ok_or_else(|| Error::unsupported(format!("{} has no TCP port", self.name)))
    }

    pub fn ping(&self) -> Result<minecraft::Ping> {
        minecraft::ping("127.0.0.1", self.port()?, Duration::from_secs(5))
    }

    pub fn players(&self) -> Result<Players> {
        self.require_minecraft()?;
        self.ping().map(|p| p.players)
    }

    pub fn require_minecraft(&self) -> Result<()> {
        if self.config.kind == ServerKind::MinecraftJava {
            return Ok(());
        }
        Err(Error::unsupported(format!("{} is not a Minecraft server", self.name)))
    }

    /// A running process is not a ready service, so ask the protocol or the port.
    pub fn wait_ready(&self) -> Result<String> {
        let deadline = Instant::now() + Duration::from_secs(self.config.ready_timeout_seconds);
        loop {
            let last = match self.probe() {
                Ok(ready) => return Ok(ready),
                Err(error) => error,
            };
            if !self.is_active() {
                return Err(Error::command(format!("{} stopped while starting", self.unit()))
                    .hint(format!("deckctl server logs {}", self.name)));
            }
            if Instant::now() >= deadline {
                return Err(Error::timeout(format!("{} is running but not ready: {}", self.name, last.message)));
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    }

    /// One readiness check without waiting.
    pub fn probe(&self) -> Result<String> {
        match self.config.kind {
            ServerKind::MinecraftJava => {
                let ping = self.ping()?;
                Ok(format!("{} with {} of {} players", ping.version, ping.players.online, ping.players.max))
            }
            ServerKind::Command => {
                for port in &self.config.tcp {
                    TcpStream::connect_timeout(&SocketAddr::from(([127, 0, 0, 1], *port)), Duration::from_secs(1))
                        .map_err(|e| Error::io(format!("port {port}"), e))?;
                }
                if self.state().active == "active" {
                    Ok("active".into())
                } else {
                    Err(Error::command("not active yet"))
                }
            }
        }
    }

    /// Announces a planned stop in the chat.
    pub fn countdown(&self, seconds: u64) -> Result<()> {
        self.require_minecraft()?;
        let mut left = seconds;
        for mark in [300, 120, 60, 30, 10, 5, 0].into_iter().filter(|m| *m < seconds) {
            self.rcon(&format!("say The server stops in {left} seconds."))?;
            std::thread::sleep(Duration::from_secs(left - mark));
            left = mark;
        }
        Ok(())
    }

    pub fn log_command(&self, follow: bool, lines: u32) -> Cmd {
        crate::platform::journal(&self.unit(), follow, lines)
    }
}
