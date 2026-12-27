use std::path::Path;
use std::time::Duration;

use sha2::{Digest, Sha256};

use super::*;
use crate::platform::{Cmd, Machine, field, list, name, properties, read_trimmed};
use crate::store;

/// Runs independent probes in parallel. A missing sensor becomes an unknown value, never an error.
pub fn gather(machine: &Machine) -> Snapshot {
    std::thread::scope(|scope| {
        let inhibitors = scope.spawn(|| inhibitors(machine));
        let storage = scope.spawn(|| storage(machine));
        let addresses = scope.spawn(|| addresses(machine));
        let usage = scope.spawn(|| cpu_usage(machine, Duration::from_millis(150)));
        let sensors = sensors(machine);
        let pick = |chip: &str, label: &str, unit: &str| {
            sensors
                .iter()
                .find(|s| s.chip == chip && s.label == label)
                .map(|s| s.reading.clone())
                .unwrap_or_else(|| Metric::unknown(unit, "sensor not found"))
        };
        Snapshot {
            taken_at: store::now(),
            identity: identity(machine),
            session: session(machine),
            displays: displays(machine),
            power: power(machine),
            gpu: Gpu {
                usage: gpu_usage(machine),
                clock: pick("amdgpu", "sclk", "MHz"),
                temperature: pick("amdgpu", "edge", "°C"),
                apu_power: pick("amdgpu", "slowPPT", "W"),
            },
            memory: memory(machine),
            fan: sensors
                .iter()
                .find(|s| s.reading.unit == "RPM")
                .map(|s| s.reading.clone())
                .unwrap_or_else(|| Metric::unknown("RPM", "no fan sensor")),
            network: network(machine, &addresses.join().unwrap_or_default()),
            game: running_game(machine),
            storage: storage.join().unwrap_or_default(),
            inhibitors: inhibitors.join().unwrap_or_default(),
            cpu: Cpu {
                usage: usage.join().unwrap_or_else(|_| Metric::unknown("%", "probe failed")),
                load_1m: Metric::from(
                    machine.read("/proc/loadavg").and_then(|t| t.split(' ').next()?.parse().ok()),
                    "",
                    "no /proc/loadavg",
                ),
                cores: machine
                    .read("/proc/stat")
                    .map(|t| t.lines().filter(|l| l.starts_with("cpu") && !l.starts_with("cpu ")).count())
                    .unwrap_or(0),
            },
            sensors,
        }
    })
}

pub fn identity(machine: &Machine) -> Identity {
    let release = machine.read("/etc/os-release").unwrap_or_default();
    let release = properties(&release);
    let text = |path: &str| machine.read(path).unwrap_or_else(|| "unknown".into());
    let machine_id = machine.read("/etc/machine-id").unwrap_or_default();
    Identity {
        hostname: text("/proc/sys/kernel/hostname"),
        product: machine
            .read("/sys/class/dmi/id/product_name")
            .map(|name| match name.as_str() {
                "Galileo" => "Steam Deck OLED (Galileo)".into(),
                "Jupiter" => "Steam Deck LCD (Jupiter)".into(),
                _ => name,
            })
            .unwrap_or_else(|| "unknown".into()),
        os: release.get("ID").unwrap_or(&"unknown").to_string(),
        os_version: release.get("VERSION_ID").unwrap_or(&"unknown").to_string(),
        kernel: text("/proc/sys/kernel/osrelease"),
        arch: std::env::consts::ARCH.into(),
        machine: if machine_id.is_empty() { "unknown".into() } else { fingerprint(&machine_id) },
        uptime_seconds: machine.read("/proc/uptime").and_then(|t| t.split('.').next()?.parse().ok()).unwrap_or(0),
    }
}

pub fn fingerprint(machine_id: &str) -> String {
    hex(&Sha256::digest(format!("deckctl:{machine_id}")))[..16].to_string()
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Looks at running compositors, so it works from an SSH session too.
pub fn session(machine: &Machine) -> SessionKind {
    let mut seen_any = false;
    for dir in machine.list("/proc") {
        let Some(comm) = read_trimmed(&dir.join("comm")) else { continue };
        seen_any = true;
        // The kernel truncates command names to 15 bytes.
        if comm.starts_with("gamescope-wl") {
            return SessionKind::Gamescope;
        }
        if comm == "plasmashell" || comm == "kwin_wayland" {
            return SessionKind::Plasma;
        }
    }
    if seen_any { SessionKind::None } else { SessionKind::Unknown }
}

pub fn displays(machine: &Machine) -> Vec<Display> {
    machine
        .list("/sys/class/drm")
        .iter()
        .filter_map(|dir| {
            let full = name(dir);
            let (_, connector) = full.split_once('-')?;
            if connector.starts_with("Writeback") {
                return None;
            }
            let status = read_trimmed(&dir.join("status"));
            let enabled = read_trimmed(&dir.join("enabled")).map(|v| v == "enabled");
            let dpms = read_trimmed(&dir.join("dpms")).map(|v| v == "On");
            Some(Display {
                connector: connector.to_string(),
                internal: connector.starts_with("eDP") || connector.starts_with("LVDS"),
                connected: match status.as_deref() {
                    Some("connected") => Tri::Yes,
                    Some("disconnected") => Tri::No,
                    _ => Tri::Unknown,
                },
                lit: enabled.zip(dpms).map(|(enabled, dpms)| enabled && dpms).into(),
            })
        })
        .collect()
}

fn power(machine: &Machine) -> Power {
    let mut ac = None;
    let mut battery = None;
    for dir in machine.list("/sys/class/power_supply") {
        match read_trimmed(&dir.join("type")).as_deref() {
            Some("Mains") => {
                let online = read_trimmed(&dir.join("online")).map(|v| v == "1");
                ac = Some(ac.unwrap_or(false) || online.unwrap_or(false));
            }
            Some("Battery") => battery = battery.or(Some(dir)),
            _ => {}
        }
    }
    let read = |file: &str| -> Option<f64> { read_trimmed(&battery.as_ref()?.join(file))?.parse().ok() };
    // Firmware reports either power (µW) or current and voltage (µA, µV).
    let watts = read("power_now").map(|v| v / 1e6).or_else(|| Some(read("current_now")? * read("voltage_now")? / 1e12));
    let health = read("charge_full")
        .zip(read("charge_full_design"))
        .or_else(|| read("energy_full").zip(read("energy_full_design")))
        .filter(|(_, design)| *design > 0.0)
        .map(|(full, design)| full / design * 100.0);
    Power {
        ac: ac.into(),
        battery_percent: Metric::from(read("capacity"), "%", "no battery reading"),
        battery_status: battery
            .as_ref()
            .and_then(|dir| read_trimmed(&dir.join("status")))
            .unwrap_or_else(|| "unknown".into()),
        battery_power: Metric::from(watts, "W", "no power reading"),
        battery_health: Metric::from(health, "%", "no design capacity"),
    }
}

fn cpu_times(machine: &Machine) -> Option<(u64, u64)> {
    let stat = machine.read("/proc/stat")?;
    let ticks: Vec<u64> = field(&stat, "cpu ")?.split_whitespace().filter_map(|v| v.parse().ok()).collect();
    let idle = ticks.get(3)? + ticks.get(4)?;
    Some((ticks.iter().take(8).sum(), idle))
}

fn cpu_usage(machine: &Machine, window: Duration) -> Metric {
    let before = cpu_times(machine);
    std::thread::sleep(window);
    let usage = before.zip(cpu_times(machine)).and_then(|((total0, idle0), (total1, idle1))| {
        let total = total1.checked_sub(total0).filter(|t| *t > 0)? as f64;
        Some((1.0 - idle1.saturating_sub(idle0) as f64 / total) * 100.0)
    });
    Metric::from(usage, "%", "no CPU counters")
}

fn gpu_usage(machine: &Machine) -> Metric {
    let busy = machine
        .list("/sys/class/drm")
        .iter()
        .find_map(|dir| read_trimmed(&dir.join("device/gpu_busy_percent"))?.parse().ok());
    Metric::from(busy, "%", "no gpu_busy_percent")
}

fn memory(machine: &Machine) -> Memory {
    let info = machine.read("/proc/meminfo").unwrap_or_default();
    let mib = |key: &str| -> Option<f64> {
        Some(field(&info, key)?.split_whitespace().next()?.parse::<f64>().ok()? / 1024.0)
    };
    let pressure = machine
        .read("/proc/pressure/memory")
        .and_then(|text| field(&text, "some avg10=")?.split(' ').next()?.parse().ok());
    Memory {
        total: Metric::from(mib("MemTotal:"), "MiB", "no /proc/meminfo"),
        available: Metric::from(mib("MemAvailable:"), "MiB", "no /proc/meminfo"),
        swap_used: Metric::from(
            mib("SwapTotal:").zip(mib("SwapFree:")).map(|(total, free)| total - free),
            "MiB",
            "no swap counters",
        ),
        pressure: Metric::from(pressure, "%", "no pressure information"),
    }
}

pub fn sensors(machine: &Machine) -> Vec<Sensor> {
    let mut sensors = Vec::new();
    for dir in machine.list("/sys/class/hwmon") {
        let Some(chip) = read_trimmed(&dir.join("name")) else { continue };
        for file in list(&dir) {
            let file_name = name(&file);
            let Some((channel, suffix)) = file_name.rsplit_once('_') else { continue };
            let kind = channel.trim_end_matches(|c: char| c.is_ascii_digit());
            // Prefer the averaged power reading when the chip offers both.
            let averaged = kind == "power" && dir.join(format!("{channel}_average")).exists();
            let wanted = if averaged { "average" } else { "input" };
            if suffix != wanted {
                continue;
            }
            let (scale, unit) = match kind {
                "temp" => (1e3, "°C"),
                "fan" => (1.0, "RPM"),
                "power" => (1e6, "W"),
                "freq" => (1e6, "MHz"),
                "in" => (1e3, "V"),
                "curr" => (1e3, "A"),
                _ => continue,
            };
            let read = |file: &Path| read_trimmed(file)?.parse::<f64>().ok();
            // amdgpu sometimes averages an empty window to exactly 0 W.
            let value = read(&file)
                .filter(|v| !averaged || *v > 0.0)
                .or_else(|| averaged.then(|| read(&dir.join(format!("{channel}_input"))))?)
                .map(|v| v / scale);
            sensors.push(Sensor {
                chip: chip.clone(),
                label: read_trimmed(&dir.join(format!("{channel}_label"))).unwrap_or_else(|| channel.into()),
                reading: Metric::from(value, unit, "sensor did not answer"),
            });
        }
    }
    sensors
}

/// Free space from `df`, which already knows the mounted filesystems.
fn storage(machine: &Machine) -> Vec<Disk> {
    let args = [
        "--output=target,fstype,size,avail",
        "-B1",
        "-x",
        "tmpfs",
        "-x",
        "devtmpfs",
        "-x",
        "overlay",
        "-x",
        "efivarfs",
        "-x",
        "squashfs",
    ];
    let Ok(output) = machine.run(Cmd::new("df", args)) else { return Vec::new() };
    let mut disks: Vec<Disk> = output.stdout.lines().skip(1).filter_map(parse_df).collect();
    disks.retain(|disk| disk.mount == "/" || disk.mount == "/home" || disk.mount.starts_with("/run/media/"));
    disks
}

/// Mount points may contain spaces, so read the fixed columns from the right.
fn parse_df(line: &str) -> Option<Disk> {
    let (rest, available) = line.trim_end().rsplit_once(char::is_whitespace)?;
    let (rest, size) = rest.trim_end().rsplit_once(char::is_whitespace)?;
    let (mount, filesystem) = rest.trim_end().rsplit_once(char::is_whitespace)?;
    let gib = |bytes: &str| bytes.parse::<f64>().ok().map(|b| b / f64::from(1 << 30));
    Some(Disk {
        mount: mount.trim_end().to_string(),
        filesystem: filesystem.to_string(),
        total: Metric::from(gib(size), "GiB", "df gave no size"),
        available: Metric::from(gib(available), "GiB", "df gave no size"),
    })
}

/// Free bytes on the filesystem that holds `path`.
pub fn disk_usage(machine: &Machine, path: &Path) -> Option<u64> {
    let path = path.to_str()?;
    let output = machine.run(Cmd::new("df", ["--output=avail", "-B1", "--", path])).ok()?;
    output.stdout.lines().nth(1)?.trim().parse().ok()
}

fn addresses(machine: &Machine) -> Vec<(String, String)> {
    let Ok(output) = machine.run(Cmd::new("ip", ["-o", "addr", "show"])) else { return Vec::new() };
    output
        .stdout
        .lines()
        .filter_map(|line| {
            let mut words = line.split_whitespace().skip(1);
            let interface = words.next()?.to_string();
            let address = words.skip_while(|w| !w.starts_with("inet")).nth(1)?;
            Some((interface, address.to_string()))
        })
        .collect()
}

fn network(machine: &Machine, addresses: &[(String, String)]) -> Vec<Interface> {
    machine
        .list("/sys/class/net")
        .iter()
        .filter(|dir| name(dir) != "lo")
        .map(|dir| {
            let interface = name(dir);
            let driver = std::fs::read_link(dir.join("device/driver")).ok();
            Interface {
                wireless: dir.join("wireless").exists() || dir.join("phy80211").exists(),
                driver: driver.map_or_else(|| "virtual".into(), |path| name(&path)),
                up: read_trimmed(&dir.join("operstate")).as_deref() == Some("up"),
                mac: read_trimmed(&dir.join("address")).unwrap_or_default(),
                addresses: addresses
                    .iter()
                    .filter(|(owner, _)| *owner == interface)
                    .map(|(_, address)| address.clone())
                    .collect(),
                name: interface,
            }
        })
        .collect()
}

pub fn inhibitors(machine: &Machine) -> Vec<Inhibitor> {
    let args = [
        "--json=short",
        "call",
        "org.freedesktop.login1",
        "/org/freedesktop/login1",
        "org.freedesktop.login1.Manager",
        "ListInhibitors",
    ];
    let parse = |text: &str| -> Option<Vec<Inhibitor>> {
        let value: serde_json::Value = serde_json::from_str(text).ok()?;
        let rows = value.pointer("/data/0")?.as_array()?;
        Some(
            rows.iter()
                .map(|row| {
                    let text = |i: usize| row[i].as_str().unwrap_or_default().to_string();
                    Inhibitor { what: text(0), who: text(1), why: text(2), mode: text(3) }
                })
                .collect(),
        )
    };
    machine.run(Cmd::new("busctl", args)).ok().and_then(|o| parse(&o.stdout)).unwrap_or_default()
}

/// Steam starts every game under `reaper SteamLaunch AppId=<id>`.
pub fn running_game(machine: &Machine) -> Option<Game> {
    machine.list("/proc").iter().find_map(|dir| {
        let pid = name(dir).parse().ok()?;
        if read_trimmed(&dir.join("comm"))? != "reaper" {
            return None;
        }
        let command = std::fs::read(dir.join("cmdline")).ok()?;
        if crate::control::is_own_launcher(&command) {
            return None;
        }
        let appid = command
            .split(|b| *b == 0)
            .find_map(|arg| std::str::from_utf8(arg).ok()?.strip_prefix("AppId=")?.parse().ok())?;
        Some(Game { appid, pid })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn df_lines_with_spaces_in_the_mount_point() {
        let disk = parse_df("/run/media/deck/ADATA   XPG EX50 ext4 1073741824 536870912").unwrap();
        assert_eq!(disk.mount, "/run/media/deck/ADATA   XPG EX50");
        assert_eq!(disk.available.value, Some(0.5));
        assert!(parse_df("nonsense").is_none());
    }
}
