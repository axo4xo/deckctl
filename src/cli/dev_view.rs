//! Terminal views of the development loop.
use std::fmt::Write;

use serde_json::Value;

use super::view::{ago, table};
use crate::deploy::Benchmark;
use crate::deploy::release::Summary;
use crate::deploy::run::{Place, Started};
use crate::files::Changes;
use crate::telemetry::{Metric, Tri};

const SHOWN: usize = 40;

pub fn changes(changes: &Changes, preview: bool) -> String {
    let mut out = String::new();
    let (copy, delete) = if preview { ("would copy", "would delete") } else { ("copied", "deleted") };
    for (verb, names) in [(copy, &changes.copied), (delete, &changes.deleted)] {
        if names.is_empty() {
            continue;
        }
        let _ = writeln!(out, "{verb} {} files", names.len());
        for name in names.iter().take(SHOWN) {
            let _ = writeln!(out, "  {name}");
        }
        if names.len() > SHOWN {
            let _ = writeln!(out, "  and {} more", names.len() - SHOWN);
        }
    }
    if out.is_empty() { "already up to date\n".into() } else { out }
}

fn revision(commit: Option<&str>, dirty: bool) -> String {
    let commit = commit.map_or("no commit", |c| &c[..c.len().min(12)]);
    if dirty { format!("{commit} + changes") } else { commit.to_string() }
}

pub fn releases(releases: &[Summary]) -> String {
    if releases.is_empty() {
        return "no releases yet\n".into();
    }
    let rows: Vec<_> = releases
        .iter()
        .map(|r| {
            let role = match (r.current, r.previous) {
                (true, _) => "active",
                (_, true) => "rollback target",
                _ => "",
            };
            vec![r.id.clone(), revision(r.commit.as_deref(), r.dirty), ago(r.created_at), role.into()]
        })
        .collect();
    table(&rows)
}

pub fn started(name: &str, started: &Started) -> String {
    match started.place {
        Place::Steam => format!("asked Steam to start {name} {}\n", started.release),
        Place::Desktop => format!("{name} {} runs in a window, see `deckctl logs {name}`\n", started.release),
        Place::Offscreen => format!("{name} {} runs off-screen, see `deckctl logs {name}`\n", started.release),
    }
}

/// (label, value, unit, whether a higher number is better)
type Line = (&'static str, Option<f64>, &'static str, Option<bool>);

fn lines(b: &Benchmark) -> Vec<Line> {
    let frame = |pick: fn(&crate::deploy::frames::FrameStats) -> f64| b.frames.as_ref().map(pick);
    let metric = |m: &Metric| m.value;
    vec![
        ("average", frame(|f| f.average_fps), "fps", Some(true)),
        ("1 % low", frame(|f| f.low_1_percent_fps), "fps", Some(true)),
        ("frame median", frame(|f| f.median_ms), "ms", Some(false)),
        ("frame p95", frame(|f| f.p95_ms), "ms", Some(false)),
        ("frame p99", frame(|f| f.p99_ms), "ms", Some(false)),
        ("frame worst", frame(|f| f.worst_ms), "ms", Some(false)),
        ("cpu", metric(&b.cpu_load), "%", Some(false)),
        ("gpu", metric(&b.gpu_load), "%", None),
        ("memory peak", metric(&b.memory_peak), "MiB", Some(false)),
        ("apu power", metric(&b.apu_power), "W", Some(false)),
        ("gpu peak", metric(&b.gpu_temperature_peak), "°C", Some(false)),
        ("fan peak", metric(&b.fan_peak), "RPM", Some(false)),
    ]
}

fn number(value: Option<f64>, unit: &str) -> String {
    value.map_or_else(|| "missing".into(), |v| format!("{v:.1} {unit}"))
}

fn conditions(b: &Benchmark) -> String {
    let place = match b.place {
        Place::Offscreen => "off-screen",
        Place::Desktop => "in a window",
        Place::Steam => "through Steam",
    };
    let power = match b.on_ac {
        Tri::Yes => "on AC",
        Tri::No => "on battery",
        Tri::Unknown => "power source unknown",
    };
    format!("{} s {place}, {}, {power}", b.requested_seconds, b.resolution)
}

pub fn benchmark_result(value: Option<&Value>) -> String {
    match value.cloned().map(serde_json::from_value::<Benchmark>) {
        Some(Ok(benchmark)) => one(&benchmark),
        _ => "the job returned no benchmark\n".into(),
    }
}

fn one(b: &Benchmark) -> String {
    let mut out = format!("{} {}\n  {}\n", b.project, revision(b.commit.as_deref(), b.dirty), conditions(b));
    if let Some(reason) = &b.frames_missing {
        let _ = writeln!(out, "  no frame times: {reason}");
    }
    let rows: Vec<_> = lines(b).into_iter().map(|(label, v, unit, _)| vec![label.into(), number(v, unit)]).collect();
    out + &table(&rows)
}

pub fn benchmarks(all: &[Benchmark]) -> String {
    if all.is_empty() {
        return "no benchmarks recorded yet\n".into();
    }
    let rows: Vec<_> = all
        .iter()
        .map(|b| {
            let fps = b.frames.as_ref().map(|f| f.average_fps);
            let p99 = b.frames.as_ref().map(|f| f.p99_ms);
            vec![
                revision(b.commit.as_deref(), b.dirty),
                ago(b.at),
                number(fps, "fps"),
                format!("p99 {}", number(p99, "ms")),
                conditions(b),
            ]
        })
        .collect();
    table(&rows)
}

pub fn compare(before: &str, old: &Benchmark, after: &str, new: &Benchmark) -> String {
    let mut rows = vec![vec![String::new(), before.to_string(), after.to_string(), "change".into()]];
    for ((label, a, unit, better), (_, b, ..)) in lines(old).into_iter().zip(lines(new)) {
        let change = match (a, b) {
            (Some(a), Some(b)) if a.abs() > f64::EPSILON => {
                let percent = (b - a) / a * 100.0;
                // Below this, two runs of the same build differ as much.
                let verdict = match better {
                    Some(up) if percent.abs() >= 3.0 => {
                        if (percent > 0.0) == up {
                            ", better"
                        } else {
                            ", worse"
                        }
                    }
                    _ => "",
                };
                format!("{percent:+.1} %{verdict}")
            }
            _ => "not comparable".into(),
        };
        rows.push(vec![label.into(), number(a, unit), number(b, unit), change]);
    }
    let mut out = table(&rows);
    if conditions(old) != conditions(new) {
        let _ = writeln!(out, "  careful, different conditions:\n    {}\n    {}", conditions(old), conditions(new));
    }
    out
}
