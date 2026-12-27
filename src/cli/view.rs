//! Terminal views. Pure functions from data to text.
use std::fmt::Write;

use serde_json::Value;

use super::output::{Color, Stream, paint};
use super::wake::Trial;
use crate::agents::AgentStatus;
use crate::error::Result;
use crate::modes::jobs::Job;
use crate::power::sleep::SleepReport;
use crate::protocol::{Check, Outcome, Overview, ServerStats};
use crate::services::State;
use crate::services::backup::{Backup, Restored};
use crate::steam::App;
use crate::steam::saves::SaveBackup;
use crate::telemetry::{Display, Metric, Process, SessionKind, Snapshot, Tri};
use crate::wake::inspect::SetupResult;
use crate::wake::{self, Report, Route, WakePath};

fn heading(text: &str) -> String {
    paint(Color::Bold, text, Stream::Stdout)
}

fn row(out: &mut String, label: &str, value: impl std::fmt::Display) {
    let _ = writeln!(out, "  {label:<12} {value}");
}

/// Left-aligned columns sized to their content. The last column is not padded.
pub fn table(rows: &[Vec<String>]) -> String {
    let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
    let width = |c: usize| rows.iter().filter_map(|r| r.get(c)).map(|v| v.chars().count()).max().unwrap_or(0);
    let widths: Vec<usize> = (0..columns).map(width).collect();
    let mut out = String::new();
    for row in rows {
        let mut line = String::from("  ");
        for (i, cell) in row.iter().enumerate() {
            let pad = if i + 1 == row.len() { 0 } else { widths[i] + 2 - cell.chars().count() };
            let _ = write!(line, "{cell}{}", " ".repeat(pad));
        }
        let _ = writeln!(out, "{}", line.trim_end());
    }
    out
}

fn gib(metric: &Metric) -> String {
    match metric.value {
        Some(mib) => format!("{:.1} GiB", mib / 1024.0),
        None => metric.to_string(),
    }
}

pub fn duration(seconds: u64) -> String {
    match seconds {
        0..60 => format!("{seconds} s"),
        60..3600 => format!("{} min", seconds / 60),
        3600..86400 => format!("{} h {} min", seconds / 3600, seconds % 3600 / 60),
        _ => format!("{} d {} h", seconds / 86400, seconds % 86400 / 3600),
    }
}

pub fn session(kind: SessionKind) -> &'static str {
    match kind {
        SessionKind::Gamescope => "Gaming Mode",
        SessionKind::Plasma => "Desktop Mode",
        SessionKind::None => "no graphical session",
        SessionKind::Unknown => "unknown",
    }
}

pub fn status(name: &str, s: &Snapshot) -> String {
    let id = &s.identity;
    let mut out = format!("{} {}\n", heading(name), id.product);
    row(&mut out, "system", format!("{} {}, kernel {}", id.os, id.os_version, id.kernel));
    row(&mut out, "awake for", duration(id.uptime_seconds));
    let game = s.game.as_ref().map(|g| format!(", running game {}", g.appid)).unwrap_or_default();
    row(&mut out, "session", format!("{}{game}", session(s.session)));
    for display in s.displays.iter().filter(|d| d.connected != Tri::No) {
        let label = if display.internal { "screen" } else { "external" };
        let power = match display.lit {
            Tri::Yes => "on",
            Tri::No => "off",
            Tri::Unknown => "unknown",
        };
        row(&mut out, label, format!("{power} ({})", display.connector));
    }
    let source = match s.power.ac {
        Tri::Yes => "AC",
        Tri::No => "battery",
        Tri::Unknown => "unknown source",
    };
    row(&mut out, "power", format!("{source}, {} {}", s.power.battery_percent, s.power.battery_status.to_lowercase()));
    row(&mut out, "cpu", format!("{}, load {}", s.cpu.usage, s.cpu.load_1m.to_string().trim()));
    row(&mut out, "gpu", format!("{}, {}, {}", s.gpu.usage, s.gpu.clock, s.gpu.temperature));
    row(&mut out, "apu power", &s.gpu.apu_power);
    row(&mut out, "fan", &s.fan);
    row(&mut out, "memory", format!("{} free of {}", gib(&s.memory.available), gib(&s.memory.total)));
    for disk in s.storage.iter().filter(|d| d.mount != "/") {
        row(&mut out, "storage", format!("{} free on {}", disk.available, disk.mount));
    }
    let blocking: Vec<_> = s.inhibitors.iter().filter(|i| i.mode.starts_with("block")).collect();
    if blocking.is_empty() {
        row(&mut out, "sleep", "allowed, nothing holds the Deck awake");
    }
    for hold in blocking {
        row(&mut out, "held awake", format!("{}: {} ({})", hold.who, hold.why, hold.what));
    }
    out
}

pub fn battery(s: &Snapshot) -> String {
    let mut out = String::new();
    row(&mut out, "charge", &s.power.battery_percent);
    row(&mut out, "status", &s.power.battery_status);
    row(&mut out, "draw", &s.power.battery_power);
    row(&mut out, "health", &s.power.battery_health);
    out
}

pub fn sensors(s: &Snapshot) -> String {
    let rows: Vec<_> = s.sensors.iter().map(|x| vec![x.chip.clone(), x.label.clone(), x.reading.to_string()]).collect();
    table(&rows)
}

pub fn storage(s: &Snapshot) -> String {
    let rows: Vec<_> = s
        .storage
        .iter()
        .map(|d| vec![d.mount.clone(), d.filesystem.clone(), format!("{} free of {}", d.available, d.total)])
        .collect();
    table(&rows)
}

pub fn processes(list: &[Process]) -> String {
    let mut rows = vec![["pid", "cpu", "memory", "name", "unit"].map(String::from).to_vec()];
    rows.extend(
        list.iter()
            .map(|p| vec![p.pid.to_string(), p.cpu.to_string(), p.memory.to_string(), p.name.clone(), p.unit.clone()]),
    );
    table(&rows)
}

pub fn checks(checks: &[Check]) -> String {
    let mut out = String::new();
    for check in checks {
        let (color, mark) = match check.outcome {
            Outcome::Ok => (Color::Green, "ok"),
            Outcome::Warn => (Color::Yellow, "warn"),
            Outcome::Fail => (Color::Red, "FAIL"),
            Outcome::Unknown => (Color::Dim, "?"),
        };
        let mark = paint(color, &format!("{mark:<5}"), Stream::Stdout);
        let _ = writeln!(out, "{mark} {:<22} {}", check.id, check.detail);
        if let Some(fix) = &check.fix {
            let _ = writeln!(out, "      {:<22} fix: {fix}", "");
        }
    }
    out
}

pub fn facts(facts: &std::collections::BTreeMap<String, String>) -> String {
    let rows: Vec<_> = facts
        .iter()
        .filter(|(_, value)| !value.is_empty())
        .map(|(key, value)| vec![key.replace('_', " "), value.clone()])
        .collect();
    table(&rows)
}

pub fn overview(name: &str, o: &Overview) -> String {
    let mut out = status(name, &o.snapshot);
    row(
        &mut out,
        "intent",
        format!("{:?}{}", o.session.intent, if o.session.dark { ", screen kept dark" } else { "" }).to_lowercase(),
    );
    for service in &o.services {
        let pid = service.pid.map(|pid| format!(", pid {pid}")).unwrap_or_default();
        row(&mut out, "server", format!("{} is {}{pid}, {}", service.name, service.active, service.memory));
    }
    for job in &o.active_jobs {
        row(&mut out, "job", format!("{} {}", job.id, job.action.label()));
    }
    out
}

pub fn displays(displays: &[Display]) -> String {
    let rows: Vec<_> = displays
        .iter()
        .map(|d| {
            vec![d.connector.clone(), format!("connected: {}", tri(d.connected)), format!("powered: {}", tri(d.lit))]
        })
        .collect();
    table(&rows)
}

fn tri(value: Tri) -> &'static str {
    match value {
        Tri::Yes => "yes",
        Tri::No => "no",
        Tri::Unknown => "unknown",
    }
}

/// Generic view for job results: one line per field.
pub fn result(value: &Value) -> String {
    let mut out = String::new();
    match value {
        Value::Object(fields) => {
            for (key, value) in fields.iter().filter(|(_, v)| !v.is_null()) {
                let text = match value {
                    Value::String(text) => text.clone(),
                    Value::Array(items) => items.iter().map(plain).collect::<Vec<_>>().join(", "),
                    Value::Object(inner) => {
                        let known = inner.iter().filter(|(_, v)| !v.is_null());
                        known
                            .map(|(k, v)| format!("{}: {}", k.replace('_', " "), plain(v)))
                            .collect::<Vec<_>>()
                            .join(", ")
                    }
                    other => other.to_string(),
                };
                if !text.is_empty() {
                    let _ = writeln!(out, "  {:<20} {text}", key.replace('_', " "));
                }
            }
        }
        Value::Null => {}
        other => {
            let _ = writeln!(out, "  {}", plain(other));
        }
    }
    out
}

fn plain(value: &Value) -> String {
    value.as_str().map_or_else(|| value.to_string(), str::to_string)
}

pub fn ago(at: i64) -> String {
    format!("{} ago", duration(u64::try_from(crate::store::now() - at).unwrap_or(0)))
}

pub fn jobs(jobs: &[Job]) -> String {
    if jobs.is_empty() {
        return "no jobs yet\n".into();
    }
    let rows: Vec<_> = jobs
        .iter()
        .map(|j| {
            let error = j.error.as_ref().map(|e| e.message.clone()).unwrap_or_default();
            vec![
                j.id.clone(),
                j.action.label().into(),
                format!("{:?}", j.status).to_lowercase(),
                ago(j.created_at),
                error,
            ]
        })
        .collect();
    table(&rows)
}

pub fn job(job: &Job) -> String {
    let mut out = format!("{} {} is {}\n", job.id, job.action.label(), format!("{:?}", job.status).to_lowercase());
    if let Some(error) = &job.error {
        let _ = writeln!(out, "  {error}");
    }
    out + &result(job.result.as_ref().unwrap_or(&Value::Null))
}

pub fn sleep(report: &SleepReport) -> String {
    if report.allowed {
        return if report.submitted { "suspending now\n".into() } else { "nothing keeps the Deck awake\n".into() };
    }
    let mut out = String::from("not suspending, the Deck is still needed:\n");
    for hold in &report.holds {
        let _ = writeln!(out, "  {}: {}", hold.who, hold.why);
    }
    for job in &report.active_jobs {
        let _ = writeln!(out, "  job {job} is running");
    }
    out
}

pub fn wake_report(report: &Report) -> String {
    match report.outcome {
        wake::Outcome::AlreadyAwake => format!("already awake in {}, nothing was sent\n", session(report.session)),
        wake::Outcome::Woken => {
            let mut out = format!("awake and verified after {:.1} s", report.ssh_ready_seconds.unwrap_or(0.0));
            match report.session_ready_seconds {
                Some(seconds) => {
                    let _ = writeln!(out, ", {} ready after {seconds:.1} s", session(report.session));
                }
                None => out += ", but no graphical session appeared\n",
            }
            out
        }
    }
}

pub fn wake_doctor(
    name: &str,
    online: bool,
    paths: &[WakePath],
    sender: &Result<Route>,
    last: Option<&Trial>,
) -> String {
    let mut out = String::new();
    if !online {
        let seen = paths.first().map(|p| ago(p.seen_at));
        let _ = writeln!(
            out,
            "{name} does not answer. {}",
            seen.map_or("It was never inspected.".into(), |s| format!("Last inspected {s}:"))
        );
    }
    for path in paths {
        let kind = if path.wireless { "Wi-Fi" } else { "Ethernet" };
        let _ = writeln!(out, "{} {kind}, {}, {}", path.interface, path.driver, path.mac);
        row(
            &mut out,
            "network",
            format!(
                "{} {}",
                path.address.as_deref().unwrap_or("not connected"),
                path.connection.as_deref().unwrap_or("")
            ),
        );
        row(&mut out, "supported", tri(path.magic_supported));
        row(&mut out, "requested", format!("{} (NetworkManager)", path.nm_setting.as_deref().unwrap_or("unknown")));
        row(&mut out, "armed now", tri(path.magic_armed));
        row(&mut out, "sleep mode", &path.sleep_mode);
        let chain: Vec<_> = path.device_wakeup.iter().map(|(device, state)| format!("{device} {state}")).collect();
        row(&mut out, "device wake", chain.join(", "));
        for missing in path.missing() {
            row(&mut out, "missing", missing);
        }
    }
    match sender {
        Ok(route) => row(&mut out, "sender", format!("this machine, {route}")),
        Err(error) => row(&mut out, "sender", &error.message),
    }
    match last {
        Some(trial) => row(
            &mut out,
            "last trial",
            format!(
                "{}: {}",
                ago(trial.at),
                if trial.slept && trial.stayed_awake { "worked" } else { "did not prove a wake" }
            ),
        ),
        None => row(&mut out, "last trial", "never tested, so wake is unproven"),
    }
    out
}

pub fn wake_setup(result: &SetupResult, here: bool, dry_run: bool) -> String {
    let path = &result.path;
    let verb = match (result.changed, dry_run) {
        (false, _) => "already enabled",
        (true, true) => "would enable",
        (true, false) => "enabled",
    };
    let mut out = format!(
        "{verb}: wake on magic packets for {} ({})\n",
        path.connection.as_deref().unwrap_or("?"),
        path.interface
    );
    if let Some(previous) = result.previous.as_deref().filter(|_| result.changed) {
        row(&mut out, "was", format!("{previous}, `deckctl wake restore` puts it back"));
    }
    for missing in path.missing() {
        row(&mut out, "missing", missing);
    }
    if result.reconnecting {
        row(&mut out, "network", "reconnecting now, so this takes effect");
    }
    if !here {
        row(&mut out, "sender", "this machine is not on the Deck's network, so the router was not recorded");
    }
    out + "next: `deckctl wake test` with someone next to the Deck\n"
}

pub fn wake_trial(trial: &Trial) -> String {
    let mut out = wake_report(&trial.report);
    row(&mut out, "really slept", if trial.slept { "yes, the kernel counted it" } else { "NO" });
    row(&mut out, "stayed awake", if trial.stayed_awake { "yes, for 30 s" } else { "NO" });
    out
}

pub fn services(services: &[State]) -> String {
    let rows: Vec<_> = services
        .iter()
        .map(|s| {
            let ports: Vec<_> =
                s.tcp.iter().map(|p| format!("{p}/tcp")).chain(s.udp.iter().map(|p| format!("{p}/udp"))).collect();
            let kind = if s.adopted { "existing unit" } else { "generated unit" };
            vec![
                s.name.clone(),
                s.active.clone(),
                s.pid.map(|p| format!("pid {p}")).unwrap_or_default(),
                s.memory.to_string(),
                ports.join(" "),
                format!("{} ({kind})", s.unit),
            ]
        })
        .collect();
    table(&rows)
}

pub fn server_stats(stats: &ServerStats) -> String {
    let mut out = String::new();
    row(&mut out, "state", format!("{}, {} restarts", stats.state.active, stats.state.restarts));
    row(&mut out, "memory", &stats.state.memory);
    if let Some(ping) = &stats.ping {
        row(&mut out, "version", &ping.version);
        row(&mut out, "players", format!("{} of {}", ping.players.online, ping.players.max));
        row(&mut out, "local ping", format!("{} ms", ping.latency_ms));
    }
    if let Some(problem) = &stats.problem {
        row(&mut out, "problem", problem);
    }
    for line in stats.ticks.iter().flat_map(|t| tick_lines(t)) {
        row(&mut out, "ticks", line);
    }
    out
}

/// RCON joins the separate chat lines of `tick query` without a break.
fn tick_lines(report: &str) -> Vec<String> {
    let mut text = report.to_string();
    for start in ["Target tick rate", "Average time per tick", "Percentiles"] {
        text = text.replace(start, &format!("\n{start}"));
    }
    text.lines().map(str::trim).filter(|l| !l.is_empty()).map(String::from).collect()
}

pub fn megabytes(bytes: u64) -> String {
    format!("{:.0} MB", bytes as f64 / 1e6)
}

pub fn backups(backups: &[Backup]) -> String {
    if backups.is_empty() {
        return "no backups made by deckctl yet\n".into();
    }
    table(&backups.iter().map(|b| vec![b.id.clone(), megabytes(b.size_bytes), b.path.clone()]).collect::<Vec<_>>())
}

pub fn restored(r: &Restored) -> String {
    let world = if r.has_world { "contains a world" } else { "has NO world/level.dat" };
    format!(
        "backup {} matches its checksum and {world}\n  {} database(s) passed their integrity check\n  unpacked to {}\n",
        r.id, r.databases_checked, r.directory
    )
}

pub fn net(name: &str, gateway: Option<&str>, o: &Overview) -> String {
    let mut out = String::new();
    row(&mut out, "gateway", gateway.unwrap_or("none configured, deckctl opens nothing"));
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

pub fn agents(status: &AgentStatus) -> String {
    let mut out = String::new();
    row(
        &mut out,
        "new jobs",
        if status.blockers.is_empty() { "accepted".into() } else { format!("refused: {}", status.blockers.join("; ")) },
    );
    row(&mut out, "running", if status.jobs.is_empty() { "none".into() } else { status.jobs.join(", ") });
    if let Some(limits) = &status.limits {
        row(
            &mut out,
            "limits",
            format!(
                "{} jobs, {} MB each, CPU weight {}, I/O weight {}",
                limits.max_jobs, limits.memory_max_mb, limits.cpu_weight, limits.io_weight
            ),
        );
    }
    row(&mut out, "t3", format!("{} {}", status.t3.version.as_deref().unwrap_or(""), status.t3.detail).trim());
    out + "  These rules cover jobs started by deckctl. T3 clients keep their own scheduling.\n"
}

pub fn games(games: &[App]) -> String {
    table(
        &games
            .iter()
            .map(|g| {
                vec![
                    g.appid.to_string(),
                    g.name.clone(),
                    megabytes(g.size_bytes),
                    if g.installed { String::new() } else { "not ready".into() },
                    g.library.clone(),
                ]
            })
            .collect::<Vec<_>>(),
    )
}

pub fn downloads(games: &[App]) -> String {
    if games.is_empty() {
        return "nothing is downloading\n".into();
    }
    table(
        &games
            .iter()
            .map(|g| {
                vec![
                    g.appid.to_string(),
                    g.name.clone(),
                    format!("{} of {}", megabytes(g.downloaded_bytes), megabytes(g.to_download_bytes)),
                    if g.downloading { "active".into() } else { "update pending".into() },
                ]
            })
            .collect::<Vec<_>>(),
    )
}

pub fn save_backups(backups: &[SaveBackup]) -> String {
    if backups.is_empty() {
        return "no save backups yet\n".into();
    }
    table(&backups.iter().map(|b| vec![b.id.clone(), megabytes(b.size_bytes), b.path.clone()]).collect::<Vec<_>>())
}
