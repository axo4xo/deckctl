//! Reads Steam's own files and starts games through Steam's URL handler. Never writes to them.
pub mod saves;
mod shortcuts;
pub mod suspend;
mod vdf;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::platform::{Cmd, Machine, field, list, name};
use crate::telemetry;
pub use shortcuts::{Shortcut, register, shortcut, shortcuts, write_desktop_file};
use vdf::Value;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct App {
    pub appid: u64,
    pub name: String,
    pub library: String,
    pub size_bytes: u64,
    pub installed: bool,
    pub downloading: bool,
    pub downloaded_bytes: u64,
    pub to_download_bytes: u64,
}

const FULLY_INSTALLED: u64 = 4;
const UPDATE_RUNNING: u64 = 256;
const DOWNLOADING: u64 = 1_048_576;

fn root(machine: &Machine) -> PathBuf {
    machine.home.join(".local/share/Steam")
}

/// Mounted libraries, including the SD card and USB disks.
pub fn libraries(machine: &Machine) -> Result<Vec<PathBuf>> {
    let file = root(machine).join("steamapps/libraryfolders.vdf");
    let text = std::fs::read_to_string(&file).map_err(|e| Error::io(file.display(), e))?;
    let parsed = vdf::parse(&text)?;
    let folders = parsed.get("libraryfolders").and_then(Value::entries).unwrap_or_default();
    Ok(folders
        .iter()
        .filter_map(|(_, entry)| entry.get("path")?.text().map(PathBuf::from))
        .filter(|path| path.join("steamapps").is_dir())
        .collect())
}

pub fn apps(machine: &Machine) -> Result<Vec<App>> {
    let mut apps = Vec::new();
    for library in libraries(machine)? {
        for file in list(&library.join("steamapps")) {
            if !name(&file).starts_with("appmanifest_") {
                continue;
            }
            let Some(app) = std::fs::read_to_string(&file).ok().and_then(|t| app(&t, &library.to_string_lossy()))
            else {
                continue;
            };
            apps.push(app);
        }
    }
    apps.sort_by_key(|app| app.name.to_lowercase());
    Ok(apps)
}

fn app(manifest: &str, library: &str) -> Option<App> {
    let parsed = vdf::parse(manifest).ok()?;
    let state = parsed.get("AppState")?;
    let number = |key: &str| state.get(key).and_then(Value::text).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
    let flags = number("StateFlags");
    Some(App {
        appid: Some(number("appid")).filter(|id| *id > 0)?,
        name: state.get("name")?.text()?.to_string(),
        library: library.to_string(),
        size_bytes: number("SizeOnDisk"),
        installed: flags & FULLY_INSTALLED != 0,
        downloading: flags & (UPDATE_RUNNING | DOWNLOADING) != 0,
        downloaded_bytes: number("BytesDownloaded"),
        to_download_bytes: number("BytesToDownload"),
    })
}

/// Proton and the runtimes are apps too, but nobody launches them.
pub fn is_tool(app: &App) -> bool {
    app.name.starts_with("Proton")
        || app.name.starts_with("Steam Linux Runtime")
        || app.name.starts_with("Steamworks Common")
}

fn installed(machine: &Machine, appid: u64) -> Result<App> {
    apps(machine)?
        .into_iter()
        .find(|app| app.appid == appid && app.installed)
        .ok_or_else(|| Error::not_found(format!("app {appid} is not installed")).hint("see `deckctl games`"))
}

/// Hands a URL to the running Steam client. Never starts a second one.
pub fn open(machine: &Machine, url: &str) -> Result<()> {
    hand_over(machine, "steam", url)
}

/// What a long press of the power button opens. Steam ignores this URL from its usual start script,
/// so this calls the same program as SteamOS's own button service.
pub fn power_menu(machine: &Machine) -> Result<()> {
    let program = machine.home.join(".steam/root/ubuntu12_32/steam");
    hand_over(machine, &program.to_string_lossy(), "steam://longpowerpress")
}

fn hand_over(machine: &Machine, program: &str, url: &str) -> Result<()> {
    machine.check(Cmd::new("systemd-run", ["--user", "--quiet", "--collect", program, "-ifrunning", url])).map(drop)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Launch {
    pub appid: u64,
    pub name: String,
    /// Steam accepted a request. That alone does not mean the game runs.
    pub requested: bool,
    pub running: bool,
}

pub fn launch(machine: &Machine, appid: u64, wait: Duration) -> Result<Launch> {
    let app = installed(machine, appid)?;
    if let Some(game) = telemetry::gather(machine).game {
        return if game.appid == appid {
            Ok(Launch { appid, name: app.name, requested: false, running: true })
        } else {
            Err(Error::refused(format!("game {} is already running", game.appid)))
        };
    }
    open(machine, &format!("steam://rungameid/{appid}"))?;
    let deadline = Instant::now() + wait;
    let running = loop {
        if telemetry::running_game(machine).is_some_and(|g| g.appid == appid) {
            break true;
        }
        if Instant::now() >= deadline {
            break false;
        }
        std::thread::sleep(Duration::from_millis(500));
    };
    Ok(Launch { appid, name: app.name, requested: true, running })
}

/// Asks the game to quit. Steam notices through its own process wrapper.
pub fn stop(machine: &Machine, appid: u64, wait: Duration) -> Result<bool> {
    let Some(game) = telemetry::running_game(machine).filter(|g| g.appid == appid) else {
        return Err(Error::not_found(format!("app {appid} is not running")));
    };
    let children = descendants(machine, game.pid);
    let pids: Vec<String> = children.iter().map(u32::to_string).collect();
    if pids.is_empty() {
        return Err(Error::command("the game has no processes to stop"));
    }
    machine.run(Cmd::new("kill", std::iter::once("-TERM").chain(pids.iter().map(String::as_str))))?;
    let deadline = Instant::now() + wait;
    while telemetry::running_game(machine).is_some_and(|g| g.appid == appid) {
        if Instant::now() >= deadline {
            return Ok(false);
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    Ok(true)
}

fn descendants(machine: &Machine, root: u32) -> Vec<u32> {
    let parents: Vec<(u32, u32)> = machine
        .list("/proc")
        .iter()
        .filter_map(|dir| {
            let pid = name(dir).parse().ok()?;
            let status = crate::platform::read_trimmed(&dir.join("status"))?;
            Some((pid, field(&status, "PPid:")?.parse().ok()?))
        })
        .collect();
    let mut found = vec![root];
    let mut next = 0;
    while let Some(parent) = found.get(next).copied() {
        found.extend(parents.iter().filter(|(_, p)| *p == parent).map(|(pid, _)| *pid));
        next += 1;
    }
    found.split_off(1)
}

/// Newest first.
pub fn screenshots(machine: &Machine, limit: usize) -> Vec<String> {
    let mut found: Vec<(std::time::SystemTime, String)> = list(&root(machine).join("userdata"))
        .iter()
        .flat_map(|user| list(&user.join("760/remote")))
        .flat_map(|game| list(&game.join("screenshots")))
        .filter(|path| path.is_file())
        .filter_map(|path| Some((path.metadata().ok()?.modified().ok()?, path.display().to_string())))
        .collect();
    found.sort_by_key(|(modified, _)| std::cmp::Reverse(*modified));
    found.into_iter().take(limit).map(|(_, path)| path).collect()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Proton {
    pub appid: u64,
    pub prefix: Option<String>,
    pub version: Option<String>,
    /// Only written when the game ran with PROTON_LOG=1.
    pub log: Option<String>,
}

pub fn proton(machine: &Machine, appid: u64) -> Result<Proton> {
    let prefix = libraries(machine)?
        .into_iter()
        .map(|library| library.join(format!("steamapps/compatdata/{appid}")))
        .find(|path| path.is_dir());
    let log = machine.home.join(format!("steam-{appid}.log"));
    Ok(Proton {
        appid,
        version: prefix.as_ref().and_then(|p| crate::platform::read_trimmed(&p.join("version"))),
        prefix: prefix.map(|p| p.join("pfx").display().to_string()),
        log: log.is_file().then(|| log.display().to_string()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifests() {
        let text = "\"AppState\"\n{\n\t\"appid\"\t\t\"620\"\n\t\"name\"\t\t\"Portal \\\"2\\\"\"\n\t\"StateFlags\"\t\t\"4\"\n\t\"SizeOnDisk\"\t\t\"123\"\n}\n";
        let app = app(text, "/lib").unwrap();
        assert_eq!((app.appid, app.name.as_str(), app.installed, app.downloading), (620, "Portal \"2\"", true, false));
        assert!(super::app("\"AppState\" { \"name\" \"x\" }", "/lib").is_none());
        assert!(super::app("\"AppState\" {", "/lib").is_none());
    }
}
