//! Terminal views. Pure functions from data to text.
use std::fmt::Write;

use super::output::{Color, Stream, paint};
use crate::protocol::{Check, Outcome};
use crate::telemetry::{Metric, Process, SessionKind, Snapshot, Tri};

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
    let rows: Vec<_> =
        s.sensors.iter().map(|x| vec![x.chip.clone(), x.label.clone(), x.reading.to_string()]).collect();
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

pub fn processes(list: &Vec<Process>) -> String {
    let mut rows = vec![["pid", "cpu", "memory", "name", "unit"].map(String::from).to_vec()];
    rows.extend(list.iter().map(|p| {
        vec![p.pid.to_string(), p.cpu.to_string(), p.memory.to_string(), p.name.clone(), p.unit.clone()]
    }));
    table(&rows)
}

pub fn checks(checks: &Vec<Check>) -> String {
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
