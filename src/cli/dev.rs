//! Copying, deploying, running and measuring from the development machine.
use std::path::{Path, PathBuf};

use serde_json::json;

use super::app::{App, QUICK};
use super::args::BenchmarkCommand;
use super::flow::{self, FOLLOW};
use super::{dev_view, output};
use crate::config::ProjectConfig;
use crate::deploy::release::{Prepared, Summary};
use crate::deploy::run::{Place, Started};
use crate::deploy::source::{self, Checkout, Watcher};
use crate::deploy::{Benchmark, Release};
use crate::error::{Error, Result};
use crate::files::{self, Endpoint, Options};
use crate::history::{Deployment, History};
use crate::modes::Action;
use crate::modes::jobs::Job;
use crate::protocol::Request;
use crate::transport::Ssh;
use crate::{paths, store};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Push,
    Pull,
}

fn ssh(app: &App) -> Result<Ssh> {
    let (name, host) = app.host()?;
    if host.local {
        return Err(Error::usage(format!("you are on {name}, copy files with cp or rsync")));
    }
    Ssh::new(&host.ssh)
}

pub fn copy(app: &App, from: &str, to: &str, direction: Direction) -> Result<()> {
    let config = app.config()?;
    let parse = |text: &str| Endpoint::parse(text, |name| config.host.contains_key(name));
    let (host, remote, changes) = match (direction, parse(from)?, parse(to)?) {
        (Direction::Push, Endpoint::Local(local), Endpoint::Remote { host, path }) => {
            let ssh = ssh(&app.on(&host))?;
            let options = Options { preview: app.global.dry_run, ..Options::default() };
            let changes = files::transfer(&ssh, &local, &format!("{}:{path}", ssh.target), &options)?;
            (host, path, changes)
        }
        (Direction::Pull, Endpoint::Remote { host, path }, Endpoint::Local(local)) => {
            let ssh = ssh(&app.on(&host))?;
            let options = Options { preview: app.global.dry_run, ..Options::default() };
            let changes = files::transfer(&ssh, &format!("{}:{path}", ssh.target), &local, &options)?;
            (host, path, changes)
        }
        (Direction::Push, ..) => return Err(Error::usage("push copies from here to host:path")),
        (Direction::Pull, ..) => return Err(Error::usage("pull copies from host:path to here")),
    };
    let value = json!({ "host": host, "path": remote, "dry_run": app.global.dry_run, "changes": changes });
    app.show(&value, |_| dev_view::changes(&changes, app.global.dry_run));
    Ok(())
}

pub fn sync(app: &App, profile: &str, accept_deletions: bool) -> Result<()> {
    let config = app.config()?;
    let sync = config.sync.get(profile).ok_or_else(|| {
        let known: Vec<_> = config.sync.keys().map(String::as_str).collect();
        Error::not_found(format!("no sync profile \"{profile}\"")).hint(format!("configured: {}", known.join(", ")))
    })?;
    let app = app.on(&sync.host);
    let ssh = ssh(&app)?;
    let local = paths::expand(&sync.local)?;
    if !local.is_dir() {
        // An unmounted source must never look like an empty one.
        return Err(Error::not_found(format!("{} is not a folder", local.display())));
    }
    let from = format!("{}/", local.display());
    let to = format!("{}:{}/", ssh.target, files::remote_path(sync.remote.trim_end_matches('/'))?);
    let options = |preview| Options { delete: sync.delete, exclude: sync.exclude.clone(), preview };
    let preview = files::transfer(&ssh, &from, &to, &options(true))?;
    let blocked = !preview.deleted.is_empty() && !accept_deletions;
    if app.global.dry_run || blocked {
        app.show(&preview, |c| dev_view::changes(c, true));
        if blocked && !app.global.dry_run {
            return Err(Error::refused(format!(
                "{} would be deleted, nothing was changed",
                dev_view::files(preview.deleted.len())
            ))
            .hint("check the list, then add --yes"));
        }
        return Ok(());
    }
    let done = files::transfer(&ssh, &from, &to, &options(false))?;
    app.show(&done, |c| dev_view::changes(c, false));
    Ok(())
}

fn project(app: &App, name: &str) -> Result<(App, ProjectConfig, PathBuf)> {
    let config = app.config()?;
    let project = config.project.get(name).cloned().ok_or_else(|| {
        Error::not_found(format!("no project \"{name}\"")).hint(format!("describe it in [project.{name}]"))
    })?;
    let directory = paths::expand(&project.directory)?;
    if !directory.is_dir() {
        return Err(Error::not_found(format!("{} is not a folder", directory.display())));
    }
    Ok((app.on(&project.host), project, directory))
}

/// Builds in `directory`, uploads what changed and activates it after the checksums match.
fn ship(app: &App, name: &str, project: &ProjectConfig, directory: &Path, rev: Option<String>) -> Result<Release> {
    let ssh = ssh(app)?;
    if !project.build.is_empty() {
        output::progress(&format!("building with `{}`", project.build.join(" ")));
        files::run_visibly(&project.build, directory)?;
    }
    let output_dir = directory.join(&project.output);
    if !output_dir.is_dir() {
        return Err(Error::not_found(format!("the build left no folder {}", output_dir.display())));
    }
    let (commit, dirty) = match rev {
        Some(commit) => (Some(commit), false),
        None => source::commit(directory),
    };
    let mut release = Release::new(name, commit, dirty, &project.launch, &output_dir)?;
    release.frame_log = project.frame_log.clone();
    let prepared: Prepared = app.call(Request::ReleasePrepare { release: release.clone() }, 660)?;
    if prepared.present {
        output::progress("this release is already on the Deck");
    } else {
        let to = format!("{}:{}/", ssh.target, files::remote_path(&prepared.path)?);
        let options = Options { delete: true, ..Options::default() };
        let changes = files::transfer(&ssh, &format!("{}/", output_dir.display()), &to, &options)?;
        output::progress(&format!("uploaded {} of {} files", changes.copied.len(), release.files.len()));
    }
    let request = Request::ReleaseActivate { release: release.clone(), keep: project.keep_releases };
    app.call::<Vec<Summary>>(request, 600)?;
    record(|history| {
        history.add_deployment(&Deployment {
            at: store::now(),
            project: name.into(),
            release: release.id.clone(),
            commit: release.commit.clone(),
            host: app.host()?.0,
        })
    });
    Ok(release)
}

pub fn deploy(app: &App, name: &str, rev: Option<&str>, start: bool) -> Result<()> {
    let (app, project, directory) = project(app, name)?;
    let commit = rev.map(|rev| source::resolve(&directory, rev)).transpose()?;
    if app.global.dry_run {
        let from = commit.map_or_else(|| directory.display().to_string(), |c| format!("commit {}", &c[..12]));
        app.say(&format!("would build {name} from {from} and activate it on {}", project.host));
        return Ok(());
    }
    let release = match commit {
        Some(commit) => {
            let checkout = Checkout::new(&directory, &commit)?;
            ship(&app, name, &project, &checkout.directory, Some(commit))?
        }
        None => ship(&app, name, &project, &directory, None)?,
    };
    let started = if start { Some(restart(&app, name)?) } else { None };
    app.show(&json!({ "release": release.id, "commit": release.commit, "started": started }), |_| {
        let mut text = format!("{name} {} is active\n", release.id);
        if let Some(started) = &started {
            text += &dev_view::started(name, started);
        }
        text
    });
    Ok(())
}

fn restart(app: &App, name: &str) -> Result<Started> {
    match app.call::<()>(Request::RunStop { project: name.into() }, 120) {
        Err(error) if error.kind != crate::error::Kind::NotFound => return Err(error),
        _ => {}
    }
    app.call(Request::Run { project: name.into(), place: None }, 60)
}

/// Failed builds are reported and the watch goes on.
pub fn watch(app: &App, name: &str, start: bool) -> Result<()> {
    let (_, project, directory) = project(app, name)?;
    let mut watcher = Watcher::new(&directory, &directory.join(&project.output));
    loop {
        if let Err(error) = deploy(app, name, None, start) {
            output::error(&error, app.global.json);
        }
        output::progress("watching for changes, stop with Ctrl-C");
        watcher.wait();
    }
}

pub fn rollback(app: &App, name: &str) -> Result<()> {
    let app = project(app, name)?.0;
    let releases: Vec<Summary> = app.call(Request::ReleaseRollback { project: name.into() }, QUICK)?;
    app.show(&releases, |r| dev_view::releases(r));
    Ok(())
}

/// Projects may live on another host than the default one. Ad hoc runs have no config.
fn project_app(app: &App, name: &str) -> Result<App> {
    Ok(match app.config()?.project.get(name) {
        Some(project) => app.on(&project.host),
        None => app.on(&app.host()?.0),
    })
}

pub fn releases(app: &App, name: &str) -> Result<()> {
    let app = project_app(app, name)?;
    let releases: Vec<Summary> = app.call(Request::Releases { project: name.into() }, QUICK)?;
    app.show(&releases, |r| dev_view::releases(r));
    Ok(())
}

pub fn run(app: &App, target: &str, place: Option<Place>) -> Result<()> {
    let is_project = app.config()?.project.contains_key(target);
    let (app, name) = if is_project || !Path::new(target).is_file() {
        (project_app(app, target)?, target.to_string())
    } else {
        ship_program(app, Path::new(target))?
    };
    let started: Started = app.call(Request::Run { project: name.clone(), place }, 60)?;
    app.show(&started, |s| dev_view::started(&name, s));
    Ok(())
}

/// `run ./build/game.x86_64`: the program and the files next to it become an ad hoc release.
fn ship_program(app: &App, path: &Path) -> Result<(App, String)> {
    let path = path.canonicalize().map_err(|e| Error::io(path.display(), e))?;
    let file =
        path.file_name().and_then(|n| n.to_str()).ok_or_else(|| Error::usage("the program needs a plain name"))?;
    let stem: String = file.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    let name = format!("run-{}", stem.chars().take(28).collect::<String>().trim_matches('-'));
    let directory = path.parent().ok_or_else(|| Error::usage("the program needs a folder"))?;
    let project = ProjectConfig {
        host: app.host()?.0,
        directory: directory.display().to_string(),
        build: Vec::new(),
        output: ".".into(),
        launch: vec![file.to_string()],
        keep_releases: 2,
        frame_log: None,
    };
    let app = app.on(&project.host);
    ship(&app, &name, &project, directory, None)?;
    Ok((app, name))
}

pub fn stop(app: &App, name: &str) -> Result<()> {
    let app = project_app(app, name)?;
    app.call::<()>(Request::RunStop { project: name.into() }, 120)?;
    app.say(&format!("{name} has stopped"));
    Ok(())
}

pub fn logs(app: &App, name: &str, follow: bool) -> Result<()> {
    let request = Request::RunLogs { project: name.into(), follow, lines: 200 };
    let timeout = if follow { 86_400 } else { QUICK };
    project_app(app, name)?.call::<serde_json::Value>(request, timeout).map(drop)
}

pub fn benchmark(app: &App, name: &str, seconds: u64, place: Option<Place>) -> Result<()> {
    let app = project_app(app, name)?;
    flow::act(&app, Action::Benchmark { project: name.into(), seconds, place }, FOLLOW)
}

fn open_history() -> Result<History> {
    History::open(&paths::data_dir()?.join("history.db"))
}

/// The history is a convenience. Problems with it never fail the real work.
fn record(write: impl FnOnce(&History) -> Result<()>) {
    if let Err(error) = open_history().and_then(|history| write(&history)) {
        output::progress(&format!("not recorded in the local history: {}", error.message));
    }
}

/// Stores a finished benchmark, also when it was picked up later with `logs`.
pub fn remember(job: &Job) {
    if !matches!(job.action, Action::Benchmark { .. }) {
        return;
    }
    if let Some(result) = job.result.clone().and_then(|r| serde_json::from_value::<Benchmark>(r).ok()) {
        record(|history| history.add_benchmark(&job.id, &result));
    }
}

pub fn history(app: &App, command: BenchmarkCommand) -> Result<()> {
    match command {
        BenchmarkCommand::List { project } => {
            let results = open_history()?.benchmarks(&project)?;
            app.show(&results, |r| dev_view::benchmarks(r));
        }
        BenchmarkCommand::Compare { project: name, before, after } => {
            let (_, _, directory) = project(app, &name)?;
            let results = open_history()?.benchmarks(&name)?;
            let find = |rev: &str| -> Result<Benchmark> {
                let commit = source::resolve(&directory, rev)?;
                results.iter().find(|b| b.commit.as_ref() == Some(&commit) && !b.dirty).cloned().ok_or_else(|| {
                    Error::not_found(format!("no benchmark of {name} at {rev} ({})", &commit[..12]))
                        .hint(format!("deckctl deploy {name} --rev {rev} && deckctl benchmark {name}"))
                })
            };
            let (old, new) = (find(&before)?, find(&after)?);
            app.show(&json!({ "before": old, "after": new }), |_| dev_view::compare(&before, &old, &after, &new));
        }
    }
    Ok(())
}

pub fn capture(app: &App, directory: &Path) -> Result<()> {
    let remote: String = app.call(Request::Capture, QUICK)?;
    let (_, host) = app.host()?;
    let path = if host.local {
        PathBuf::from(&remote)
    } else {
        std::fs::create_dir_all(directory).map_err(|e| Error::io(directory.display(), e))?;
        let ssh = Ssh::new(&host.ssh)?;
        let from = format!("{}:{}", ssh.target, files::remote_path(&remote)?);
        files::transfer(&ssh, &from, &format!("{}/", directory.display()), &Options::default())?;
        directory.join(Path::new(&remote).file_name().unwrap_or_default())
    };
    app.show(&json!({ "path": path }), |_| format!("{}\n", path.display()));
    Ok(())
}
