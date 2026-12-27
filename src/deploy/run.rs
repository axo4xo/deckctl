//! Starts the active release of a project as a user unit.
use serde::{Deserialize, Serialize};

use super::release::{self, Release};
use crate::error::{Error, Result};
use crate::platform::{Cmd, Machine};
use crate::telemetry::{self, SessionKind};

/// The Deck's own panel, so off-screen results stay comparable.
pub const WIDTH: u32 = 1280;
pub const HEIGHT: u32 = 800;
pub const REFRESH: u32 = 90;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub enum Place {
    /// A window in Desktop Mode
    Desktop,
    /// Through its Steam entry, visible in Gaming Mode
    Steam,
    /// A headless gamescope: real GPU work, nothing on the screen
    Offscreen,
}

impl std::fmt::Display for Place {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Place::Desktop => "in a window",
            Place::Steam => "through Steam",
            Place::Offscreen => "off-screen",
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Started {
    pub release: String,
    pub place: Place,
    /// Absent when Steam owns the process.
    pub unit: Option<String>,
}

pub fn unit(project: &str) -> String {
    format!("deckctl-run-{project}.service")
}

pub fn is_active(machine: &Machine, project: &str) -> bool {
    machine.run(machine.user_systemctl(["is-active", "--quiet", &unit(project)])).is_ok_and(|o| o.ok())
}

/// Gaming Mode only shows windows that Steam started, so anything else would run invisibly there.
fn choose(machine: &Machine, project: &str, wanted: Option<Place>) -> Result<Place> {
    let session = telemetry::gather(machine).session;
    match (wanted, session) {
        (Some(Place::Desktop), s) if s != SessionKind::Plasma => {
            Err(Error::refused("the Deck is not in Desktop Mode").hint("deckctl desktop"))
        }
        (Some(place), _) => Ok(place),
        (None, SessionKind::Plasma) => Ok(Place::Desktop),
        (None, _) if crate::steam::shortcut(machine, project).is_some() => Ok(Place::Steam),
        (None, _) => Err(Error::refused("Gaming Mode only shows programs that Steam knows")
            .hint(format!("deckctl steam add {project} once, or deckctl run {project} --in offscreen"))),
    }
}

pub fn start(machine: &Machine, project: &str, place: Option<Place>) -> Result<Started> {
    let (_, release) = release::current(machine, project)?;
    let place = choose(machine, project, place)?;
    if is_active(machine, project) {
        return Err(Error::refused(format!("{project} is already running")).hint(format!("deckctl stop {project}")));
    }
    if place == Place::Steam {
        let shortcut = crate::steam::shortcut(machine, project)
            .ok_or_else(|| Error::not_found(format!("{project} has no Steam entry")))?;
        crate::steam::open(machine, &format!("steam://rungameid/{}", shortcut.game_id()))?;
        return Ok(Started { release: release.id, place, unit: None });
    }
    machine.check(command(machine, project, place, &[])?)?;
    Ok(Started { release: release.id, place, unit: Some(unit(project)) })
}

/// The transient unit for the active release. `env` is added for benchmarks.
pub fn command(machine: &Machine, project: &str, place: Place, env: &[(String, String)]) -> Result<Cmd> {
    let (directory, release) = release::current(machine, project)?;
    let mut args = vec![
        "--user".to_string(),
        "--quiet".into(),
        "--collect".into(),
        "--expand-environment=no".into(),
        format!("--unit={}", unit(project)),
        format!("--description=deckctl run {project}"),
        format!("--working-directory={}", directory.display()),
    ];
    args.extend(env.iter().map(|(key, value)| format!("--setenv={key}={value}")));
    args.push("--".into());
    if place == Place::Offscreen {
        args.extend(["gamescope", "--backend", "headless"].map(String::from));
        for (flag, value) in [("-W", WIDTH), ("-H", HEIGHT), ("-r", REFRESH)] {
            args.extend([flag.to_string(), value.to_string()]);
        }
        args.push("--".into());
    }
    args.extend(argv(&directory, &release));
    Ok(Cmd::new("systemd-run", args))
}

fn argv(directory: &std::path::Path, release: &Release) -> Vec<String> {
    let program = directory.join(release.program()).to_string_lossy().into_owned();
    std::iter::once(program).chain(release.launch.iter().skip(1).cloned()).collect()
}

pub fn stop(machine: &Machine, project: &str) -> Result<()> {
    if !is_active(machine, project) {
        return Err(Error::not_found(format!("{project} is not running")));
    }
    machine.check(machine.user_systemctl(["stop", &unit(project)]).timeout(100)).map(drop)
}

pub fn log_command(project: &str, follow: bool, lines: u32) -> Result<Cmd> {
    crate::config::check_name("project", project)?;
    Ok(crate::platform::journal(&unit(project), follow, lines))
}

/// A stable entry point: the script always starts the active release.
pub fn add_to_steam(machine: &Machine, project: &str) -> Result<bool> {
    let (_, release) = release::current(machine, project)?;
    let root = release::root(machine, project)?;
    let script = root.join("launch");
    let words: Vec<String> = std::iter::once(format!("./{}", release.program()))
        .chain(release.launch.iter().skip(1).cloned())
        .map(|word| format!("'{}'", word.replace('\'', r"'\''")))
        .collect();
    let text = format!(
        "#!/bin/sh\n# Generated by deckctl.\ncd \"$(dirname \"$0\")/current\" && exec {} \"$@\"\n",
        words.join(" ")
    );
    crate::store::write_atomic(&script, text.as_bytes())?;
    std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755))
        .map_err(|e| Error::io(script.display(), e))?;
    let desktop = root.join(format!("{project}.desktop"));
    crate::steam::write_desktop_file(&desktop, project, "Development build from deckctl", &script)?;
    crate::steam::register(machine, project, &desktop)
}
