use std::collections::BTreeMap;
use std::net::Ipv4Addr;

use serde::{Deserialize, Serialize};

use super::net::{Cidr, MacAddr};
use crate::error::{Error, Result};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub schema: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_host: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub host: BTreeMap<String, HostConfig>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub server: BTreeMap<String, ServerConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agents: Option<AgentsConfig>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub project: BTreeMap<String, ProjectConfig>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub sync: BTreeMap<String, SyncConfig>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            schema: super::SCHEMA,
            default_host: None,
            host: BTreeMap::new(),
            server: BTreeMap::new(),
            agents: None,
            project: BTreeMap::new(),
            sync: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostConfig {
    /// SSH alias or destination. Empty only when `local` is set.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub ssh: String,
    /// This config belongs to the host itself, so run operations in process.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub local: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gateway: Option<String>,
    /// Absolute path of the installed Linux binary, written by `bootstrap`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binary: Option<String>,
    /// Hash of the machine ID, written by `connect`. Checked on top of the SSH host key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<String>,
    #[serde(default, skip_serializing_if = "WakeConfig::is_unset")]
    pub wake: WakeConfig,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WakeMethod {
    #[default]
    Auto,
    Ethernet,
    Wifi,
    Off,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct WakeConfig {
    pub method: WakeMethod,
    #[serde(with = "super::net::empty_is_none")]
    pub mac: Option<MacAddr>,
    #[serde(with = "super::net::empty_is_none")]
    pub broadcast: Option<Ipv4Addr>,
    /// The home subnet. The sender refuses to broadcast when it is on any other network.
    #[serde(with = "super::net::empty_is_none")]
    pub network: Option<Cidr>,
    /// The home router's MAC, to tell two networks with the same subnet apart.
    #[serde(with = "super::net::empty_is_none")]
    pub router_mac: Option<MacAddr>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub relay_ssh: String,
    pub timeout_seconds: u64,
}

impl Default for WakeConfig {
    fn default() -> Self {
        Self {
            method: WakeMethod::Auto,
            mac: None,
            broadcast: None,
            network: None,
            router_mac: None,
            relay_ssh: String::new(),
            timeout_seconds: 90,
        }
    }
}

impl WakeConfig {
    fn is_unset(&self) -> bool {
        *self == Self::default()
    }
}

impl HostConfig {
    pub(super) fn validate(&self) -> Result<()> {
        match (self.local, self.ssh.is_empty()) {
            (true, false) => return Err(Error::config("local hosts must not set ssh")),
            (false, true) => return Err(Error::config("ssh must name an SSH alias or user@host")),
            (false, false) => check_ssh_target("ssh", &self.ssh)?,
            (true, true) => {}
        }
        if let Some(gateway) = &self.gateway {
            check_ssh_target("gateway", gateway)?;
        }
        if let Some(binary) = &self.binary
            && !is_safe_remote_path(binary)
        {
            return Err(Error::config("binary must be a plain absolute path"));
        }
        self.wake.validate()
    }
}

/// Reject anything OpenSSH or a shell could read as an option or syntax.
pub fn check_ssh_target(field: &str, target: &str) -> Result<()> {
    let valid = !target.is_empty()
        && target.len() <= 255
        && !target.starts_with('-')
        && target.chars().all(|c| c.is_ascii_alphanumeric() || "._@:-%".contains(c));
    if valid {
        return Ok(());
    }
    Err(Error::config(format!("{field} \"{target}\" is not a plain SSH alias or user@host")))
}

pub fn is_safe_remote_path(path: &str) -> bool {
    path.starts_with('/')
        && !path.contains("..")
        && path.chars().all(|c| c.is_ascii_alphanumeric() || "/._-".contains(c))
}

impl WakeConfig {
    fn validate(&self) -> Result<()> {
        if !(5..=600).contains(&self.timeout_seconds) {
            return Err(Error::config("wake.timeout_seconds must be between 5 and 600"));
        }
        if !self.relay_ssh.is_empty() {
            check_ssh_target("wake.relay_ssh", &self.relay_ssh)?;
        }
        let Some(broadcast) = self.broadcast else { return Ok(()) };
        if broadcast.is_broadcast() || !broadcast.is_private() {
            return Err(Error::config(format!(
                "wake.broadcast {broadcast} must be a private subnet broadcast address"
            )));
        }
        match self.network {
            Some(network) if network.broadcast() != broadcast => Err(Error::config(format!(
                "wake.broadcast {broadcast} does not belong to wake.network {network}"
            ))),
            Some(_) => Ok(()),
            None => Err(Error::config("wake.broadcast needs wake.network")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ServerKind {
    MinecraftJava,
    Command,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServerConfig {
    pub kind: ServerKind,
    pub host: String,
    #[serde(default)]
    pub directory: String,
    /// Adopt this existing systemd user unit instead of generating one from `argv`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub argv: Vec<String>,
    #[serde(default)]
    pub tcp: Vec<u16>,
    #[serde(default)]
    pub udp: Vec<u16>,
    #[serde(default)]
    pub public: bool,
    /// Address friends use, checked from outside once a gateway is configured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub public_address: Option<String>,
    #[serde(default = "yes")]
    pub require_ac: bool,
    #[serde(default = "yes")]
    pub keep_awake: bool,
    #[serde(default = "default_memory")]
    pub min_free_memory_mb: u64,
    #[serde(default = "default_ready")]
    pub ready_timeout_seconds: u64,
}

fn yes() -> bool {
    true
}
fn default_memory() -> u64 {
    1024
}
fn default_ready() -> u64 {
    180
}

impl ServerConfig {
    pub(super) fn validate(&self) -> Result<()> {
        match &self.unit {
            Some(unit) => {
                let stem = unit.strip_suffix(".service").unwrap_or_default();
                let valid = !stem.is_empty()
                    && stem.chars().all(|c| c.is_ascii_alphanumeric() || "-_@.".contains(c));
                if !valid {
                    return Err(Error::config(format!("unit \"{unit}\" is not a service unit name")));
                }
                if !self.argv.is_empty() {
                    return Err(Error::config("set either unit or argv, not both"));
                }
            }
            None if self.argv.first().is_none_or(String::is_empty) => {
                return Err(Error::config("argv is required when no unit is adopted"));
            }
            None => {}
        }
        if self.argv.iter().any(|a| a.contains(['\n', '\0'])) {
            return Err(Error::config("argv must not contain line breaks"));
        }
        if self.tcp.contains(&0) || self.udp.contains(&0) {
            return Err(Error::config("port 0 is not valid"));
        }
        if self.kind == ServerKind::MinecraftJava && self.tcp.is_empty() {
            return Err(Error::config("a minecraft-java server needs its game port in tcp"));
        }
        if self.public && self.tcp.is_empty() && self.udp.is_empty() {
            return Err(Error::config("public = true needs at least one port"));
        }
        if !(5..=1800).contains(&self.ready_timeout_seconds) {
            return Err(Error::config("ready_timeout_seconds must be between 5 and 1800"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BatteryPolicy {
    #[default]
    Drain,
    Allow,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentsConfig {
    pub environment: String,
    #[serde(default)]
    pub on_battery: BatteryPolicy,
    #[serde(default = "default_warn")]
    pub warn_below_percent: u8,
    #[serde(default = "default_jobs")]
    pub max_jobs: u32,
    #[serde(default = "default_weight")]
    pub cpu_weight: u32,
    #[serde(default = "default_weight")]
    pub io_weight: u32,
    #[serde(default = "default_job_memory")]
    pub memory_max_mb: u64,
}

fn default_warn() -> u8 {
    30
}
fn default_jobs() -> u32 {
    2
}
fn default_weight() -> u32 {
    50
}
fn default_job_memory() -> u64 {
    4096
}

impl AgentsConfig {
    pub(super) fn validate(&self) -> Result<()> {
        if self.environment.is_empty() || self.environment.len() > 64 {
            return Err(Error::config("environment must be 1 to 64 characters"));
        }
        if !(1..=100).contains(&self.warn_below_percent) {
            return Err(Error::config("warn_below_percent must be between 1 and 100"));
        }
        if !(1..=10_000).contains(&self.cpu_weight) || !(1..=10_000).contains(&self.io_weight) {
            return Err(Error::config("cpu_weight and io_weight must be between 1 and 10000"));
        }
        if self.max_jobs == 0 || self.memory_max_mb < 128 {
            return Err(Error::config("max_jobs must be at least 1 and memory_max_mb at least 128"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectConfig {
    pub host: String,
    /// Source directory on this machine.
    pub directory: String,
    #[serde(default)]
    pub build: Vec<String>,
    /// Build output to deploy, relative to `directory`.
    pub output: String,
    /// Launch command, relative to the deployed release.
    pub launch: Vec<String>,
    #[serde(default = "default_keep")]
    pub keep_releases: usize,
    /// Benchmark log written by the game, relative to the release. One frame time in ms per line,
    /// or a MangoHud CSV.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_log: Option<String>,
}

fn default_keep() -> usize {
    3
}

impl ProjectConfig {
    pub(super) fn validate(&self) -> Result<()> {
        if self.launch.first().is_none_or(String::is_empty) {
            return Err(Error::config("launch must name the program to start"));
        }
        for (field, path) in [("output", &self.output), ("launch", &self.launch[0])] {
            check_relative(field, path)?;
        }
        if let Some(log) = &self.frame_log {
            check_relative("frame_log", log)?;
        }
        if self.keep_releases < 2 {
            return Err(Error::config("keep_releases must be at least 2, or rollback is impossible"));
        }
        Ok(())
    }
}

pub fn check_relative(field: &str, path: &str) -> Result<()> {
    let path_ref = std::path::Path::new(path);
    let inside = !path.is_empty()
        && path_ref
            .components()
            .all(|c| matches!(c, std::path::Component::Normal(_) | std::path::Component::CurDir));
    if inside {
        return Ok(());
    }
    Err(Error::config(format!("{field} \"{path}\" must be a relative path without \"..\"")))
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SyncConfig {
    pub host: String,
    pub local: String,
    pub remote: String,
    #[serde(default)]
    pub exclude: Vec<String>,
    /// Remove remote files that no longer exist locally. Always previewed first.
    #[serde(default)]
    pub delete: bool,
}
