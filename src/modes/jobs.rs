//! Long operations as systemd user units. The Deck owns a job from the moment `submit` returns.
use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::actions::{self, Action};
use super::{screen, state};
use crate::error::{Error, Result};
use crate::platform::{Cmd, Machine};
use crate::protocol::{Event, Level};
use crate::store;
use crate::transport::OnEvent;

const KEEP: usize = 50;
const LOCK_WAIT: Duration = Duration::from_secs(120);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Status {
    Queued,
    Running,
    Done,
    Failed,
    /// The unit vanished without a result, for example after a reboot.
    Interrupted,
}

impl Status {
    pub fn is_active(self) -> bool {
        matches!(self, Status::Queued | Status::Running)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Job {
    pub id: String,
    pub action: Action,
    pub status: Status,
    pub created_at: i64,
    pub finished_at: Option<i64>,
    pub result: Option<Value>,
    pub error: Option<Error>,
}

/// A random idempotency key for one request.
pub fn new_key() -> Result<String> {
    let mut bytes = [0; 16];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut bytes))
        .map_err(|e| Error::io("/dev/urandom", e))?;
    Ok(crate::telemetry::hex(&bytes))
}

pub fn unit(id: &str) -> String {
    format!("deckctl-job-{id}.service")
}

fn dir(machine: &Machine, id: &str) -> Result<PathBuf> {
    let valid = id.len() == 12 && id.chars().all(|c| c.is_ascii_hexdigit());
    if !valid {
        return Err(Error::usage(format!("\"{id}\" is not a job ID")));
    }
    Ok(machine.state.join("jobs").join(id))
}

/// The ID comes from the idempotency key, so a repeated request finds the first job.
pub fn id_for(key: &str) -> String {
    use sha2::{Digest, Sha256};
    crate::telemetry::hex(&Sha256::digest(key))[..12].to_string()
}

pub fn submit(machine: &Machine, key: &str, action: Action) -> Result<Job> {
    if key.len() < 16 {
        return Err(Error::usage("the idempotency key is too short"));
    }
    let id = id_for(key);
    let path = dir(machine, &id)?;
    fs::create_dir_all(machine.state.join("jobs")).map_err(|e| Error::io("jobs", e))?;
    match fs::create_dir(&path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => return get(machine, &id),
        Err(e) => return Err(Error::io(path.display(), e)),
    }
    let mut job = Job {
        id,
        action,
        status: Status::Queued,
        created_at: store::now(),
        finished_at: None,
        result: None,
        error: None,
    };
    save(machine, &job)?;
    if let Err(error) = start(machine, &job.id) {
        job.status = Status::Failed;
        job.finished_at = Some(store::now());
        job.error = Some(error.clone());
        save(machine, &job)?;
        return Err(error);
    }
    prune(machine);
    Ok(job)
}

fn start(machine: &Machine, id: &str) -> Result<()> {
    let unit = format!("--unit={}", unit(id));
    let exe = screen::helper()?;
    let args = [
        "--user",
        "--quiet",
        "--collect",
        &unit,
        "--description=deckctl job",
        "--property=RuntimeMaxSec=3600",
        &exe,
        "internal",
        "job",
        id,
    ];
    machine.check(Cmd::new("systemd-run", args)).map(drop)
}

fn save(machine: &Machine, job: &Job) -> Result<()> {
    store::write_json(&dir(machine, &job.id)?.join("job.json"), job)
}

pub fn get(machine: &Machine, id: &str) -> Result<Job> {
    let mut job: Job = store::read_json(&dir(machine, id)?.join("job.json"))?
        .ok_or_else(|| Error::not_found(format!("no job {id}")))?;
    let settling = store::now() - job.created_at < 3;
    if job.status.is_active() && !settling && !unit_active(machine, id) {
        // Read again: the job may have finished between the two checks.
        job = store::read_json(&dir(machine, id)?.join("job.json"))?.unwrap_or(job);
        if job.status.is_active() {
            job.status = Status::Interrupted;
        }
    }
    Ok(job)
}

fn unit_active(machine: &Machine, id: &str) -> bool {
    machine
        .run(machine.user_systemctl(["is-active", &unit(id)]))
        .is_ok_and(|o| matches!(o.stdout.trim(), "active" | "activating" | "deactivating"))
}

/// Newest first.
pub fn list(machine: &Machine) -> Vec<Job> {
    let mut jobs: Vec<Job> = crate::platform::list(&machine.state.join("jobs"))
        .iter()
        .filter_map(|path| get(machine, &crate::platform::name(path)).ok())
        .collect();
    jobs.sort_by_key(|job| std::cmp::Reverse((job.created_at, job.id.clone())));
    jobs
}

fn prune(machine: &Machine) {
    for job in list(machine).into_iter().skip(KEEP).filter(|j| !j.status.is_active()) {
        if let Ok(path) = dir(machine, &job.id) {
            let _ = fs::remove_dir_all(path);
        }
    }
}

/// Body of the job unit.
pub fn execute(machine: &Machine, id: &str, config: &crate::config::Config) -> Result<()> {
    let mut job = get(machine, id)?;
    let events = dir(machine, id)?.join("events.jsonl");
    let mut log =
        fs::File::options().create(true).append(true).open(&events).map_err(|e| Error::io(events.display(), e))?;
    let mut report = |event: Event| {
        eprintln!("{}", event.message);
        if let Ok(mut line) = serde_json::to_vec(&event) {
            line.push(b'\n');
            let _ = log.write_all(&line);
        }
    };
    job.status = Status::Running;
    save(machine, &job)?;
    let outcome = exclusive(machine, &job.action, &mut report)
        .and_then(|_lock| actions::perform(machine, config, &job.action, &mut report));
    job.finished_at = Some(store::now());
    match outcome {
        Ok(result) => {
            job.status = Status::Done;
            job.result = Some(result);
        }
        Err(error) => {
            report(Event::new(Level::Error, error.message.clone()));
            job.status = Status::Failed;
            job.error = Some(error);
        }
    }
    save(machine, &job)
}

/// One transition at a time. Recovery and display-on never wait for this lock.
fn exclusive(machine: &Machine, action: &Action, report: OnEvent) -> Result<fs::File> {
    let file = state::lock_file(machine, action.lock())?;
    let deadline = Instant::now() + LOCK_WAIT;
    let mut told = false;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(fs::TryLockError::WouldBlock) => {}
            Err(fs::TryLockError::Error(e)) => return Err(Error::io("job lock", e)),
        }
        if Instant::now() >= deadline {
            return Err(Error::timeout(format!("another transition blocked \"{}\"", action.label())));
        }
        if !std::mem::replace(&mut told, true) {
            report(Event::new(Level::Info, "waiting for the current operation to finish"));
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Replays a job's events and follows it until it ends.
pub fn follow(machine: &Machine, id: &str, on_event: OnEvent) -> Result<Job> {
    let path = dir(machine, id)?.join("events.jsonl");
    let mut offset = 0;
    let mut pending = String::new();
    loop {
        // Read the status before the events, so nothing written in between gets lost.
        let job = get(machine, id)?;
        if let Ok(mut file) = fs::File::open(&path) {
            let _ = file.seek(SeekFrom::Start(offset));
            offset += file.read_to_string(&mut pending).unwrap_or(0) as u64;
        }
        while let Some(end) = pending.find('\n') {
            let line: String = pending.drain(..=end).collect();
            if let Ok(event) = serde_json::from_str(&line) {
                on_event(event);
            }
        }
        if !job.status.is_active() {
            return Ok(job);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::platform::FakeRunner;

    const KEY: &str = "0123456789abcdef";

    fn machine(dir: &std::path::Path, runner: Arc<FakeRunner>) -> Machine {
        Machine::fixture(&dir.join("root"), &dir.join("state"), runner)
    }

    #[test]
    fn a_repeated_request_starts_one_job() {
        let dir = tempfile::tempdir().unwrap();
        let runner = Arc::new(FakeRunner::default().on("systemd-run", ""));
        let machine = machine(dir.path(), runner.clone());
        let first = submit(&machine, KEY, Action::Headless).unwrap();
        let second = submit(&machine, KEY, Action::Headless).unwrap();
        assert_eq!(first.id, second.id);
        assert_eq!(runner.calls().iter().filter(|c| c.starts_with("systemd-run")).count(), 1);
        assert_eq!(list(&machine).len(), 1);
    }

    #[test]
    fn a_job_that_cannot_start_is_reported_as_failed() {
        let dir = tempfile::tempdir().unwrap();
        let machine = machine(dir.path(), Arc::new(FakeRunner::default().fail("systemd-run", 1, "no bus")));
        assert!(submit(&machine, KEY, Action::Headless).is_err());
        assert_eq!(list(&machine)[0].status, Status::Failed);
    }

    #[test]
    fn a_vanished_unit_is_interrupted() {
        let dir = tempfile::tempdir().unwrap();
        let runner = FakeRunner::default().on("systemd-run", "").fail("systemctl --user --no-pager is-active", 3, "");
        let machine = machine(dir.path(), Arc::new(runner));
        let mut job = submit(&machine, KEY, Action::Headless).unwrap();
        job.created_at -= 60;
        save(&machine, &job).unwrap();
        assert_eq!(get(&machine, &job.id).unwrap().status, Status::Interrupted);
    }

    #[test]
    fn job_ids_cannot_escape_the_directory() {
        let dir = tempfile::tempdir().unwrap();
        let machine = machine(dir.path(), Arc::new(FakeRunner::default()));
        for bad in ["../../etc", "", "zzzzzzzzzzzz", "0123456789ab/"] {
            assert!(get(&machine, bad).is_err(), "{bad}");
        }
    }
}
