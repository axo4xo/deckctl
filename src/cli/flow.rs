//! Submitting jobs, following them, and waking the Deck first when asked to.
use std::io::Read;
use std::time::Duration;

use serde_json::Value;

use super::app::{App, QUICK};
use super::{output, view, wake};
use crate::error::{Error, Kind, Result};
use crate::modes::Action;
use crate::modes::jobs::{Job, Status};
use crate::protocol::Request;

/// A job may run this long while we watch. It continues on the Deck if we stop.
const WATCH: u64 = 3600;

pub fn new_key() -> Result<String> {
    let mut bytes = [0; 16];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut bytes))
        .map_err(|e| Error::io("/dev/urandom", e))?;
    Ok(crate::telemetry::hex(&bytes))
}

pub struct Options {
    pub wake: bool,
    pub detach: bool,
}

impl From<super::args::Start> for Options {
    fn from(start: super::args::Start) -> Self {
        Self { wake: start.wake, detach: start.detach }
    }
}

pub const FOLLOW: Options = Options { wake: false, detach: false };

/// Wake, submit exactly once, follow. A failed wake returns before anything is requested.
pub fn act(app: &App, action: Action, options: Options) -> Result<()> {
    if app.global.dry_run {
        let mut plan = format!("would run \"{}\" on {}", action.label(), app.host()?.0);
        if options.wake {
            plan += &format!(", {}", wake::describe(app)?);
        }
        app.say(&plan);
        return Ok(());
    }
    if options.wake {
        wake::ensure(app)?;
    }
    let job = submit(app, &new_key()?, &action)?;
    if options.detach {
        app.show(&job, |job| format!("job {} accepted, follow it with `deckctl logs --follow {}`\n", job.id, job.id));
        return Ok(());
    }
    output::progress(&format!("job {} accepted, the Deck owns it now", job.id));
    let job = follow(app, &job.id)?;
    finish(app, &job)
}

/// The same key finds the same job, so repeating a request after a lost answer is safe.
fn submit(app: &App, key: &str, action: &Action) -> Result<Job> {
    let request = || Request::Submit { key: key.into(), action: action.clone() };
    match app.call(request(), QUICK) {
        Err(error) if matches!(error.kind, Kind::Unreachable | Kind::Timeout | Kind::Protocol) => {
            output::progress("no answer, asking again with the same request ID");
            std::thread::sleep(Duration::from_secs(1));
            app.call(request(), QUICK)
        }
        answer => answer,
    }
}

pub fn follow(app: &App, id: &str) -> Result<Job> {
    app.call(Request::Follow { id: id.into() }, WATCH).map_err(|error| {
        if matches!(error.kind, Kind::Unreachable | Kind::Protocol | Kind::Timeout) {
            error.hint(format!("the job continues on the Deck, reattach with `deckctl logs --follow {id}`"))
        } else {
            error
        }
    })
}

pub fn finish(app: &App, job: &Job) -> Result<()> {
    match (&job.status, &job.error) {
        (Status::Failed, Some(error)) => Err(error.clone()),
        (Status::Interrupted, _) => Err(Error::command(format!("job {} ended without a result", job.id))),
        _ => {
            app.show(job, |job| match &job.action {
                Action::Benchmark { .. } => super::dev_view::benchmark_result(job.result.as_ref()),
                _ => view::result(job.result.as_ref().unwrap_or(&Value::Null)),
            });
            super::dev::remember(job);
            Ok(())
        }
    }
}

fn is_job_id(text: &str) -> bool {
    text.len() == 12 && text.chars().all(|c| c.is_ascii_hexdigit())
}

pub fn jobs(app: &App, id: Option<String>) -> Result<()> {
    match id {
        Some(id) => app.show(&app.call::<Job>(Request::Job { id }, QUICK)?, view::job),
        None => app.show(&app.call::<Vec<Job>>(Request::Jobs, QUICK)?, |v| view::jobs(v)),
    }
    Ok(())
}

pub fn logs(app: &App, id: Option<String>, wait: bool) -> Result<()> {
    let id = match id {
        // Anything that is not a job ID names a project.
        Some(name) if !is_job_id(&name) => return super::dev::logs(app, &name, wait),
        Some(id) => id,
        None => {
            let jobs: Vec<Job> = app.call(Request::Jobs, QUICK)?;
            jobs.into_iter().next().ok_or_else(|| Error::not_found("no jobs yet"))?.id
        }
    };
    let job: Job = app.call(Request::Job { id: id.clone() }, QUICK)?;
    if job.status.is_active() && !wait {
        app.show(&job, view::job);
        output::progress(&format!("still running, add --follow to watch {id}"));
        return Ok(());
    }
    let job = follow(app, &id)?;
    app.show(&job, view::job);
    super::dev::remember(&job);
    Ok(())
}
