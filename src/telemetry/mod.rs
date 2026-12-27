//! Read-only snapshot of a machine. Every number carries a unit or a reason why it is unknown.
mod probes;
mod processes;

use serde::{Deserialize, Serialize};

pub use probes::{
    disk_usage, displays, fingerprint, gather, hex, identity, inhibitors, running_game, sensors, session,
};
pub use processes::{Process, processes};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Metric {
    pub value: Option<f64>,
    pub unit: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unknown: Option<String>,
}

impl Metric {
    pub fn known(value: f64, unit: &str) -> Self {
        Self { value: Some((value * 1000.0).round() / 1000.0), unit: unit.into(), unknown: None }
    }

    pub fn unknown(unit: &str, reason: &str) -> Self {
        Self { value: None, unit: unit.into(), unknown: Some(reason.into()) }
    }

    pub fn from(value: Option<f64>, unit: &str, reason: &str) -> Self {
        value.map_or_else(|| Self::unknown(unit, reason), |v| Self::known(v, unit))
    }
}

impl std::fmt::Display for Metric {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.value {
            Some(v) if v.fract() == 0.0 || v.abs() >= 100.0 => write!(f, "{v:.0} {}", self.unit),
            Some(v) => write!(f, "{v:.1} {}", self.unit),
            None => write!(f, "unknown ({})", self.unknown.as_deref().unwrap_or("no reason given")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Tri {
    Yes,
    No,
    Unknown,
}

impl From<Option<bool>> for Tri {
    fn from(value: Option<bool>) -> Self {
        match value {
            Some(true) => Tri::Yes,
            Some(false) => Tri::No,
            None => Tri::Unknown,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SessionKind {
    Gamescope,
    Plasma,
    None,
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Snapshot {
    pub taken_at: i64,
    pub identity: Identity,
    pub session: SessionKind,
    pub displays: Vec<Display>,
    pub power: Power,
    pub cpu: Cpu,
    pub gpu: Gpu,
    pub memory: Memory,
    pub fan: Metric,
    pub sensors: Vec<Sensor>,
    pub storage: Vec<Disk>,
    pub network: Vec<Interface>,
    pub inhibitors: Vec<Inhibitor>,
    pub game: Option<Game>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Identity {
    pub hostname: String,
    pub product: String,
    pub os: String,
    pub os_version: String,
    pub kernel: String,
    pub arch: String,
    /// Truncated hash of /etc/machine-id. The raw ID stays on the machine.
    pub machine: String,
    pub uptime_seconds: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Display {
    pub connector: String,
    pub internal: bool,
    pub connected: Tri,
    /// The kernel's view of the output, not the backlight or a compositor setting.
    pub lit: Tri,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Power {
    pub ac: Tri,
    pub battery_percent: Metric,
    pub battery_status: String,
    pub battery_power: Metric,
    pub battery_health: Metric,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Cpu {
    pub usage: Metric,
    pub load_1m: Metric,
    pub cores: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Gpu {
    pub usage: Metric,
    pub clock: Metric,
    pub temperature: Metric,
    pub apu_power: Metric,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Memory {
    pub total: Metric,
    pub available: Metric,
    pub swap_used: Metric,
    /// Share of the last 10 s in which some task waited for memory.
    pub pressure: Metric,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Sensor {
    pub chip: String,
    pub label: String,
    pub reading: Metric,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Disk {
    pub mount: String,
    pub filesystem: String,
    pub total: Metric,
    pub available: Metric,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Interface {
    pub name: String,
    pub wireless: bool,
    pub driver: String,
    pub up: bool,
    pub mac: String,
    pub addresses: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Inhibitor {
    pub who: String,
    pub what: String,
    pub why: String,
    pub mode: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Game {
    pub appid: u64,
    pub pid: u32,
}
