//! Admission of jobs that deckctl launches. T3's own scheduling stays under T3's control.
pub mod t3;

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::config::{AgentsConfig, BatteryPolicy, Config};
use crate::error::{Error, Result};
use crate::platform::{Cmd, Machine};
use crate::store;
use crate::telemetry::{self, Snapshot, Tri};

const PREFIX: &str = "deckctl-agent-";
const MIN_FREE_MIB: f64 = 2048.0;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Admission {
    Enabled,
    /// Running jobs finish, new ones are refused.
    Draining,
    #[default]
    Disabled,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentStatus {
    pub admission: Admission,
    /// Why a job submitted right now would be refused. Empty means it would run.
    pub blockers: Vec<String>,
    pub jobs: Vec<String>,
    pub limits: Option<AgentsConfig>,
    pub t3: t3::T3Status,
}

fn file(machine: &Machine) -> std::path::PathBuf {
    machine.state.join("agents.json")
}

pub fn admission(machine: &Machine) -> Admission {
    store::read_json(&file(machine)).ok().flatten().unwrap_or_default()
}

pub fn set_admission(machine: &Machine, admission: Admission) -> Result<()> {
    store::write_json(&file(machine), &admission)
}

pub fn jobs(machine: &Machine) -> Vec<String> {
    let pattern = format!("{PREFIX}*");
    let args = ["list-units", "--plain", "--no-legend", "--state=active,activating", &pattern];
    let output = machine.check(machine.user_systemctl(args)).unwrap_or_default();
    output.lines().filter_map(|l| l.split_whitespace().next()).map(String::from).collect()
}

pub fn log_command(unit: &str, follow: bool) -> Result<Cmd> {
    let valid = unit.starts_with(PREFIX) && unit.chars().all(|c| c.is_ascii_alphanumeric() || "-.".contains(c));
    if !valid {
        return Err(Error::usage(format!("\"{unit}\" is not a deckctl agent job")));
    }
    Ok(crate::platform::journal(unit, follow, 200))
}

/// Pure policy, so every combination can be tested.
pub fn blockers(admission: Admission, limits: &AgentsConfig, snapshot: &Snapshot, running: usize) -> Vec<String> {
    let mut blockers = Vec::new();
    match admission {
        Admission::Enabled => {}
        Admission::Draining => blockers.push("draining, only running jobs finish".into()),
        Admission::Disabled => blockers.push("agent jobs are disabled, see `deckctl agents enable`".into()),
    }
    if limits.on_battery == BatteryPolicy::Drain && snapshot.power.ac != Tri::Yes {
        blockers.push("the Deck is not confirmed to be on AC".into());
    }
    if let Some(percent) = snapshot.power.battery_percent.value
        && percent < f64::from(limits.warn_below_percent)
    {
        blockers.push(format!("battery is at {percent:.0} %"));
    }
    if let Some(game) = &snapshot.game {
        blockers.push(format!("game {} is running", game.appid));
    }
    if snapshot.memory.available.value.is_none_or(|free| free < MIN_FREE_MIB) {
        blockers.push("less than 2 GiB of memory are free".into());
    }
    if running >= limits.max_jobs as usize {
        blockers.push(format!("{running} jobs already run"));
    }
    blockers
}

fn limits(config: &Config) -> Result<&AgentsConfig> {
    config.agents.as_ref().ok_or_else(|| Error::config("no [agents] section in the Deck's config"))
}

pub fn status(machine: &Machine, config: &Config) -> Result<AgentStatus> {
    let snapshot = telemetry::gather(machine);
    let jobs = jobs(machine);
    let admission = admission(machine);
    Ok(AgentStatus {
        blockers: blockers(admission, limits(config)?, &snapshot, jobs.len()),
        admission,
        jobs,
        limits: config.agents.clone(),
        t3: t3::status(machine),
    })
}

/// Runs a command as a background job with its own memory limit and low CPU and I/O weight.
pub fn deploy(machine: &Machine, config: &Config, key: &str, directory: &str, argv: &[String]) -> Result<String> {
    let limits = limits(config)?;
    if argv.first().is_none_or(String::is_empty) {
        return Err(Error::usage("no command given"));
    }
    let snapshot = telemetry::gather(machine);
    let blockers = blockers(admission(machine), limits, &snapshot, jobs(machine).len());
    if !blockers.is_empty() {
        return Err(Error::refused(format!("job not accepted: {}", blockers.join("; "))));
    }
    let directory = machine.expand(directory);
    if !directory.is_dir() {
        return Err(Error::not_found(format!("{} is not a directory", directory.display())));
    }
    let unit = format!("{PREFIX}{}.service", crate::modes::jobs::id_for(key));
    if machine.run(machine.user_systemctl(["is-active", "--quiet", &unit])).is_ok_and(|o| o.ok()) {
        return Ok(unit);
    }
    let mut args = vec![
        "--user".to_string(),
        "--quiet".into(),
        "--collect".into(),
        // Otherwise systemd-run would expand variables inside the user's arguments.
        "--expand-environment=no".into(),
        format!("--unit={unit}"),
        "--description=deckctl agent job".into(),
        format!("--working-directory={}", directory.display()),
        format!("--property=CPUWeight={}", limits.cpu_weight),
        format!("--property=IOWeight={}", limits.io_weight),
        format!("--property=MemoryMax={}M", limits.memory_max_mb),
        "--property=OOMScoreAdjust=500".into(),
        "--property=Nice=10".into(),
        "--".into(),
    ];
    args.push(program(&directory, &argv[0])?);
    args.extend(argv[1..].iter().cloned());
    machine.check(Cmd::new("systemd-run", args))?;
    Ok(unit)
}

/// systemd-run looks up `./task.sh` in its own directory, not in the job's.
fn program(directory: &Path, name: &str) -> Result<String> {
    if !name.contains('/') || name.starts_with('/') {
        return Ok(name.to_string());
    }
    let path = directory.join(name);
    match path.canonicalize() {
        Ok(path) if path.is_file() => Ok(path.to_string_lossy().into_owned()),
        _ => Err(Error::not_found(format!("{} is not a file", path.display()))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::telemetry::{Game, Metric};

    fn limits() -> AgentsConfig {
        toml::from_str("environment = \"Steam Deck\"").unwrap()
    }

    fn snapshot() -> Snapshot {
        let dir = tempfile::tempdir().unwrap();
        let machine =
            Machine::fixture(dir.path(), dir.path(), std::sync::Arc::new(crate::platform::FakeRunner::default()));
        let mut s = telemetry::gather(&machine);
        s.power.ac = Tri::Yes;
        s.power.battery_percent = Metric::known(90.0, "%");
        s.memory.available = Metric::known(8000.0, "MiB");
        s
    }

    #[test]
    fn a_relative_program_belongs_to_the_job_directory() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("task.sh"), "").unwrap();
        let found = program(dir.path(), "./task.sh").unwrap();
        assert_eq!(found, dir.path().canonicalize().unwrap().join("task.sh").to_string_lossy());
        assert!(program(dir.path(), "./missing").is_err());
        assert_eq!(program(dir.path(), "git").unwrap(), "git");
        assert_eq!(program(dir.path(), "/usr/bin/git").unwrap(), "/usr/bin/git");
    }

    #[test]
    fn admission_policy() {
        let ok = snapshot();
        assert!(blockers(Admission::Enabled, &limits(), &ok, 0).is_empty());
        assert_eq!(blockers(Admission::Draining, &limits(), &ok, 0).len(), 1);
        assert_eq!(blockers(Admission::Disabled, &limits(), &ok, 0).len(), 1);
        assert_eq!(blockers(Admission::Enabled, &limits(), &ok, 2).len(), 1);

        let mut playing = ok.clone();
        playing.game = Some(Game { appid: 620, pid: 1 });
        assert_eq!(blockers(Admission::Enabled, &limits(), &playing, 0).len(), 1);

        let mut handheld = ok.clone();
        handheld.power.ac = Tri::No;
        handheld.power.battery_percent = Metric::known(20.0, "%");
        assert_eq!(blockers(Admission::Enabled, &limits(), &handheld, 0).len(), 2);

        // Missing sensors must not count as permission.
        let mut blind = ok;
        blind.power.ac = Tri::Unknown;
        blind.memory.available = Metric::unknown("MiB", "x");
        assert_eq!(blockers(Admission::Enabled, &limits(), &blind, 0).len(), 2);
    }
}
