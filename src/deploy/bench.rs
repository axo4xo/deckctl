//! One measured run. Every value was logged by the game, MangoHud or the kernel, or is marked missing.
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::frames::{self, FrameStats, Log};
use super::release;
use super::run::{self, Place};
use crate::error::{Error, Result};
use crate::platform::{Machine, list, name};
use crate::protocol::{Event, Level};
use crate::store;
use crate::telemetry::{self, Metric, SessionKind, Tri};
use crate::transport::OnEvent;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Benchmark {
    pub project: String,
    pub release: String,
    pub commit: Option<String>,
    pub dirty: bool,
    pub at: i64,
    pub requested_seconds: u64,
    pub place: Place,
    pub resolution: String,
    pub frames: Option<FrameStats>,
    /// Why there are no frame times. They are never estimated.
    pub frames_missing: Option<String>,
    pub cpu_load: Metric,
    pub gpu_load: Metric,
    pub memory_peak: Metric,
    pub apu_power: Metric,
    pub gpu_temperature_peak: Metric,
    pub fan_peak: Metric,
    pub on_ac: Tri,
    pub battery_percent: Metric,
    /// Raw log on the Deck.
    pub log: Option<String>,
}

/// Values the kernel gives once per second while the game runs.
#[derive(Default)]
struct Samples {
    cpu: Vec<f64>,
    gpu: Vec<f64>,
    memory: Vec<f64>,
    power: Vec<f64>,
    temperature: Vec<f64>,
    fan: Vec<f64>,
}

fn average(values: &[f64], unit: &str) -> Metric {
    let mean = (!values.is_empty()).then(|| values.iter().sum::<f64>() / values.len() as f64);
    Metric::from(mean, unit, "no samples")
}

fn peak(values: &[f64], unit: &str) -> Metric {
    Metric::from(values.iter().copied().reduce(f64::max), unit, "no samples")
}

pub fn run(machine: &Machine, project: &str, seconds: u64, place: Option<Place>, report: OnEvent) -> Result<Benchmark> {
    if !(5..=1800).contains(&seconds) {
        return Err(Error::usage("the duration must be between 5 and 1800 seconds"));
    }
    let (directory, release) = release::current(machine, project)?;
    let before = telemetry::gather(machine);
    if let Some(game) = &before.game {
        return Err(Error::refused(format!("game {} is running and would distort the result", game.appid)));
    }
    if run::is_active(machine, project) {
        return Err(Error::refused(format!("{project} is already running")).hint(format!("deckctl stop {project}")));
    }
    let place = match place {
        Some(Place::Steam) => {
            return Err(Error::unsupported("a run through Steam cannot be measured by deckctl"));
        }
        Some(place) => place,
        None if before.session == SessionKind::Plasma => Place::Desktop,
        None => Place::Offscreen,
    };
    let at = store::now();
    let logs = release::root(machine, project)?.join("benchmarks").join(at.to_string());
    std::fs::create_dir_all(&logs).map_err(|e| Error::io(logs.display(), e))?;
    // An invisible overlay, because MangoHud does not log at all with no_display.
    let environment = [
        ("MANGOHUD".to_string(), "1".to_string()),
        (
            "MANGOHUD_CONFIG".to_string(),
            format!(
                "alpha=0,background_alpha=0,autostart_log=1,log_interval=0,log_duration={seconds},output_folder={}",
                logs.display()
            ),
        ),
    ];
    let own_log = release.frame_log.as_ref().map(|path| directory.join(path));
    let own_log_before = own_log.as_deref().and_then(modified);

    report(Event::new(Level::Info, format!("running {} for {seconds} s {place}", release.id)));
    machine.check(run::command(machine, project, place, &environment)?)?;
    let started = Instant::now();
    // MangoHud needs a moment before its log starts and after it ends.
    let end = Duration::from_secs(seconds + 4);
    let mut samples = Samples::default();
    let mut ended_early = false;
    while started.elapsed() < end {
        std::thread::sleep(Duration::from_millis(850));
        if !run::is_active(machine, project) {
            ended_early = true;
            break;
        }
        let now = telemetry::gather(machine);
        samples.cpu.extend(now.cpu.usage.value);
        samples.gpu.extend(now.gpu.usage.value);
        samples.memory.extend(now.memory.total.value.zip(now.memory.available.value).map(|(t, a)| t - a));
        samples.power.extend(now.gpu.apu_power.value);
        samples.temperature.extend(now.gpu.temperature.value);
        samples.fan.extend(now.fan.value);
    }
    if !ended_early {
        run::stop(machine, project)?;
    } else {
        report(Event::new(Level::Warn, format!("{project} ended after {} s", started.elapsed().as_secs())));
    }

    let fresh_own_log = own_log.filter(|path| modified(path) != own_log_before && path.is_file());
    let path = fresh_own_log.or_else(|| mangohud_log(&logs));
    let log = path.as_deref().map_or_else(
        || Err(Error::unsupported("neither the game nor MangoHud wrote a frame log")),
        |path| std::fs::read_to_string(path).map_err(|e| Error::io(path.display(), e)).and_then(|t| frames::parse(&t)),
    );
    let (log, missing) = match log {
        Ok(log) => (log, None),
        Err(error) => (Log::default(), Some(error.message)),
    };
    // MangoHud samples per frame, so prefer it over the slower kernel samples.
    let better =
        |column: &str, unit: &str, other: Metric| log.average(column).map_or(other, |v| Metric::known(v, unit));
    Ok(Benchmark {
        project: project.into(),
        release: release.id,
        commit: release.commit,
        dirty: release.dirty,
        at,
        requested_seconds: seconds,
        place,
        resolution: match place {
            Place::Offscreen => format!("{}x{} at {} Hz", run::WIDTH, run::HEIGHT, run::REFRESH),
            _ => "chosen by the game".into(),
        },
        frames: frames::stats(&log.frame_ms),
        frames_missing: missing,
        cpu_load: better("cpu_load", "%", average(&samples.cpu, "%")),
        gpu_load: better("gpu_load", "%", average(&samples.gpu, "%")),
        memory_peak: peak(&samples.memory, "MiB"),
        apu_power: average(&samples.power, "W"),
        gpu_temperature_peak: peak(&samples.temperature, "°C"),
        fan_peak: peak(&samples.fan, "RPM"),
        on_ac: before.power.ac,
        battery_percent: before.power.battery_percent,
        log: path.map(|p| p.display().to_string()),
    })
}

fn modified(path: &Path) -> Option<std::time::SystemTime> {
    path.metadata().ok()?.modified().ok()
}

/// The per-frame file, not the summary next to it.
fn mangohud_log(directory: &Path) -> Option<PathBuf> {
    list(directory).into_iter().find(|path| {
        let name = name(path);
        name.ends_with(".csv") && !name.ends_with("_summary.csv")
    })
}
