//! Runs on the Deck: which adapter could wake it, and what is missing.
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::platform::{Cmd, Machine, field, name, read_trimmed};
use crate::store;
use crate::telemetry::Tri;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WakePath {
    pub interface: String,
    pub wireless: bool,
    pub driver: String,
    pub mac: String,
    pub address: Option<String>,
    pub connection: Option<String>,
    pub connection_uuid: Option<String>,
    /// NetworkManager's stored wake setting for this connection.
    pub nm_setting: Option<String>,
    /// The hardware and driver claim support for magic packets.
    pub magic_supported: Tri,
    /// The driver is armed right now.
    pub magic_armed: Tri,
    /// Kernel wake permission along the device path, nearest first.
    pub device_wakeup: Vec<(String, String)>,
    pub sleep_mode: String,
    pub seen_at: i64,
}

impl WakePath {
    pub fn missing(&self) -> Vec<String> {
        let mut missing = Vec::new();
        match self.magic_supported {
            Tri::No => missing.push(format!("{} has no magic-packet support", self.interface)),
            Tri::Unknown => missing.push(format!("the {} driver does not report wake support", self.driver)),
            Tri::Yes => {}
        }
        if self.magic_supported != Tri::No && !self.nm_enabled() {
            missing.push("NetworkManager does not request wake on magic packets".into());
        }
        if self.nm_enabled() && self.magic_armed == Tri::No {
            missing.push("the setting is saved but not active until the network reconnects".into());
        }
        missing
    }

    pub fn nm_enabled(&self) -> bool {
        let magic = if self.wireless { 0x8 } else { 0x40 };
        let flags = self.nm_setting.as_deref().and_then(|s| s.split_whitespace().next());
        flags.is_some_and(|text| match text.strip_prefix("0x") {
            Some(hex) => u32::from_str_radix(hex, 16).is_ok_and(|bits| bits & magic != 0),
            None => text.contains("magic"),
        })
    }

    fn setting(&self) -> &'static str {
        if self.wireless { "802-11-wireless.wake-on-wlan" } else { "802-3-ethernet.wake-on-lan" }
    }
}

/// Every physical adapter with a link, wired first.
pub fn inspect(machine: &Machine) -> Vec<WakePath> {
    let mut paths: Vec<WakePath> = machine
        .list("/sys/class/net")
        .iter()
        .filter(|dir| dir.join("device").exists())
        .map(|dir| inspect_one(machine, dir))
        .collect();
    paths.sort_by_key(|p| (p.address.is_none(), p.wireless));
    paths
}

fn inspect_one(machine: &Machine, dir: &Path) -> WakePath {
    let interface = name(dir);
    let wireless = dir.join("wireless").exists() || dir.join("phy80211").exists();
    let nm = |fields: &str| {
        machine
            .check(Cmd::new("nmcli", ["-g", fields, "device", "show", &interface]))
            .ok()
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
    };
    let connection_uuid = nm("GENERAL.CON-UUID");
    let mut path = WakePath {
        wireless,
        driver: std::fs::read_link(dir.join("device/driver")).map(|p| name(&p)).unwrap_or_else(|_| "unknown".into()),
        mac: read_trimmed(&dir.join("address")).unwrap_or_default(),
        address: nm("IP4.ADDRESS").and_then(|a| a.split('|').next().map(|a| a.trim().to_string())),
        connection: nm("GENERAL.CONNECTION"),
        nm_setting: None,
        magic_supported: Tri::Unknown,
        magic_armed: Tri::Unknown,
        device_wakeup: device_wakeup(dir),
        sleep_mode: machine
            .read("/sys/power/mem_sleep")
            .and_then(|t| Some(t.split('[').nth(1)?.split(']').next()?.to_string()))
            .unwrap_or_else(|| "unknown".into()),
        seen_at: store::now(),
        connection_uuid,
        interface,
    };
    if let Some(uuid) = &path.connection_uuid {
        let args = ["-g", path.setting(), "connection", "show", uuid];
        path.nm_setting = machine.check(Cmd::new("nmcli", args)).ok().map(|t| t.trim().to_string());
    }
    if wireless {
        wowlan(machine, dir, &mut path);
    } else {
        wake_on_lan(machine, &mut path);
    }
    path
}

fn wowlan(machine: &Machine, dir: &Path, path: &mut WakePath) {
    let phy = std::fs::read_link(dir.join("phy80211")).map(|p| name(&p)).unwrap_or_else(|_| "phy0".into());
    if let Ok(info) = machine.check(Cmd::new("iw", ["phy", &phy, "info"])) {
        path.magic_supported = Some(info.contains("wake up on magic packet")).into();
    }
    if let Ok(state) = machine.check(Cmd::new("iw", ["phy", &phy, "wowlan", "show"])) {
        path.magic_armed = Some(state.contains("magic")).into();
    }
}

fn wake_on_lan(machine: &Machine, path: &mut WakePath) {
    // Without ethtool, or without permission, the driver's answer stays unknown.
    let Ok(text) = machine.check(Cmd::new("ethtool", [&path.interface])) else { return };
    let trimmed: String = text.lines().map(|l| l.trim().to_string() + "\n").collect();
    path.magic_supported = field(&trimmed, "Supports Wake-on:").map(|modes| modes.contains('g')).into();
    path.magic_armed = field(&trimmed, "Wake-on:").map(|modes| modes.contains('g')).into();
}

/// Reads `power/wakeup` from the adapter up through its USB or PCI parents.
fn device_wakeup(dir: &Path) -> Vec<(String, String)> {
    let Ok(device) = dir.join("device").canonicalize() else { return Vec::new() };
    device
        .ancestors()
        .take_while(|path| name(path) != "devices" && path.components().count() > 1)
        .filter_map(|path| Some((name(path), read_trimmed(&path.join("power/wakeup")).filter(|v| !v.is_empty())?)))
        .collect()
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Originals {
    /// Connection UUID, setting name and the value before deckctl changed it.
    pub settings: Vec<(String, String, String)>,
}

fn originals_file(machine: &Machine) -> PathBuf {
    machine.state.join("wake-originals.json")
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SetupResult {
    pub path: WakePath,
    pub changed: bool,
    pub previous: Option<String>,
    pub reconnecting: bool,
}

/// Turns on magic-packet wake for the active connection of one adapter and nothing else.
pub fn setup(machine: &Machine, interface: Option<&str>, reconnect: bool, dry_run: bool) -> Result<SetupResult> {
    let paths = inspect(machine);
    let path = match interface {
        Some(wanted) => paths.into_iter().find(|p| p.interface == wanted),
        None => paths.into_iter().find(|p| p.address.is_some() && p.magic_supported != Tri::No),
    }
    .ok_or_else(|| Error::unsupported("no connected adapter reports wake support"))?;
    if path.magic_supported == Tri::No {
        return Err(Error::unsupported(format!("{} cannot wake on magic packets", path.interface)));
    }
    let uuid = path
        .connection_uuid
        .clone()
        .ok_or_else(|| Error::unsupported(format!("{} has no active NetworkManager connection", path.interface)))?;
    let previous = path.nm_setting.clone();
    let change = !path.nm_enabled();
    if dry_run {
        return Ok(SetupResult { path, changed: change, previous, reconnecting: false });
    }
    if change {
        let setting = path.setting();
        let mut originals: Originals = store::read_json(&originals_file(machine))?.unwrap_or_default();
        if !originals.settings.iter().any(|(u, s, _)| *u == uuid && s == setting) {
            originals.settings.push((uuid.clone(), setting.into(), previous.clone().unwrap_or("default".into())));
            store::write_json(&originals_file(machine), &originals)?;
        }
        modify(machine, &uuid, setting, "magic")?;
    }
    let reconnecting = reconnect && path.magic_armed != Tri::Yes;
    if reconnecting {
        // Detached, because this drops the very connection the request may have used.
        let args = ["--user", "--quiet", "--collect", "--on-active=2s", "nmcli", "connection", "up", &uuid];
        machine.check(Cmd::new("systemd-run", args))?;
    }
    let path = inspect(machine).into_iter().find(|p| p.interface == path.interface).unwrap_or(path);
    Ok(SetupResult { path, changed: change, previous, reconnecting })
}

/// Puts back every setting `setup` changed.
pub fn restore(machine: &Machine) -> Result<usize> {
    let originals: Originals = store::read_json(&originals_file(machine))?.unwrap_or_default();
    for (uuid, setting, value) in &originals.settings {
        // nmcli prints "0x1 (default)" but accepts only the number or the name.
        modify(machine, uuid, setting, value.split_whitespace().next().unwrap_or("default"))?;
    }
    if !originals.settings.is_empty() {
        std::fs::remove_file(originals_file(machine)).map_err(|e| Error::io("wake-originals.json", e))?;
    }
    Ok(originals.settings.len())
}

/// Polkit lets the seated user change connections, but not a bare SSH session. A user unit counts
/// as the seated user.
fn modify(machine: &Machine, uuid: &str, setting: &str, value: &str) -> Result<()> {
    let args =
        ["--user", "--quiet", "--pipe", "--wait", "--collect", "nmcli", "connection", "modify", uuid, setting, value];
    machine.check(Cmd::new("systemd-run", args)).map(drop)
}
