//! A Deck made of a captured sysfs tree plus a tiny systemd, logind and gamescope.
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use deckctl::config::Config;
use deckctl::error::{Error, Result};
use deckctl::platform::{Cmd, Machine, Output, Runner};
use deckctl::power::button::STEAM_LISTENER;

pub const WORLD: &str = "world.service";
const PANEL: &str = "sys/class/drm/card0-eDP-1";
const STEAM: &str = "steam-launcher.service";
const STEAM_LOG: &str = "home/deck/.local/share/Steam/logs/webhelper_js.txt";

struct Unit {
    pid: u32,
    /// Reason of the inhibitor this unit holds, if any.
    why: Option<String>,
    /// Unit that systemd starts when this one ends.
    then: Option<String>,
}

pub struct FakeDeck {
    root: PathBuf,
    units: Mutex<BTreeMap<String, Unit>>,
    calls: Mutex<Vec<String>>,
    pids: AtomicU32,
    pub display_broken: AtomicBool,
    /// Goes dark, but reports a timeout. Switching on does nothing.
    pub display_stuck: AtomicBool,
    pub timers_broken: AtomicBool,
    _temp: tempfile::TempDir,
}

fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap().flatten() {
        let (from, to) = (entry.path(), to.join(entry.file_name()));
        if entry.file_type().unwrap().is_symlink() {
            std::os::unix::fs::symlink(std::fs::read_link(from).unwrap(), to).unwrap();
        } else if from.is_dir() {
            copy(&from, &to);
        } else {
            std::fs::copy(from, to).unwrap();
        }
    }
}

impl FakeDeck {
    pub fn new() -> Arc<Self> {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("root");
        copy(&Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/galileo"), &root);
        let deck = Self {
            root,
            units: Mutex::default(),
            calls: Mutex::default(),
            pids: AtomicU32::new(100),
            display_broken: AtomicBool::new(false),
            display_stuck: AtomicBool::new(false),
            timers_broken: AtomicBool::new(false),
            _temp: temp,
        };
        deck.set_panel(true);
        deck.start_session();
        Arc::new(deck)
    }

    fn start_session(&self) {
        self.start(STEAM);
        self.start(STEAM_LISTENER);
        self.steam_logs("2026-12-27 16:51:12", "SuspendResumeStore - 1.1ms");
    }

    fn steam_logs(&self, time: &str, text: &str) {
        let path = self.root.join(STEAM_LOG);
        let old = std::fs::read_to_string(&path).unwrap_or_default();
        self.write(STEAM_LOG, &format!("{old}[{time}] SteamUI: INFO: {text}\n"));
    }

    /// Steam asked for a suspend and never saw a resume.
    pub fn refuse_a_suspend(&self) {
        self.steam_logs("2026-12-27 22:18:55", "SuspendResume: PrepareForSystemSuspend succeeded");
    }

    pub fn steam_gets_the_power_button(&self) -> bool {
        self.pid(STEAM_LISTENER).is_some()
    }

    pub fn steam_pid(&self) -> u32 {
        self.pid(STEAM).unwrap()
    }

    /// Makes the buttons readable. A guard listens until the returned lock is dropped.
    pub fn buttons(self: &Arc<Self>) -> std::fs::File {
        self.write("sys/class/input/event3/device/name", "AT Translated Set 2 keyboard\n");
        self.write("dev/input/event3", "");
        deckctl::modes::state::lock(&self.machine(), "listening").unwrap()
    }

    pub fn machine(self: &Arc<Self>) -> Machine {
        Machine::fixture(&self.root, &self.root.join("state"), self.clone())
    }

    pub fn write(&self, path: &str, text: &str) {
        let path = self.root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    pub fn remove(&self, path: &str) {
        let path = self.root.join(path);
        if path.is_dir() { std::fs::remove_dir_all(path) } else { std::fs::remove_file(path) }.unwrap();
    }

    pub fn set_panel(&self, lit: bool) {
        self.write(&format!("{PANEL}/dpms"), if lit { "On\n" } else { "Off\n" });
        self.write(&format!("{PANEL}/enabled"), if lit { "enabled\n" } else { "disabled\n" });
    }

    pub fn panel_is_on(&self) -> bool {
        std::fs::read_to_string(self.root.join(PANEL).join("dpms")).unwrap().trim() == "On"
    }

    pub fn start(&self, unit: &str) -> u32 {
        let mut units = self.units.lock().unwrap();
        let fresh = || Unit { pid: self.pids.fetch_add(1, Ordering::Relaxed), why: None, then: None };
        units.entry(unit.into()).or_insert_with(fresh).pid
    }

    pub fn pid(&self, unit: &str) -> Option<u32> {
        self.units.lock().unwrap().get(unit).map(|u| u.pid)
    }

    pub fn has_restore_timer(&self) -> bool {
        self.units.lock().unwrap().keys().any(|name| name.starts_with("deckctl-restore-"))
    }

    /// Every unit is gone and the panel is on, but files stay.
    pub fn reboot(&self) {
        self.units.lock().unwrap().clear();
        self.write("proc/sys/kernel/random/boot_id", "another-boot\n");
        self.set_panel(true);
        self.start_session();
    }

    pub fn holds(&self) -> usize {
        self.units.lock().unwrap().values().filter(|u| u.why.is_some()).count()
    }

    pub fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }

    fn systemctl(&self, args: &[String]) -> Output {
        let words: Vec<&str> = args.iter().map(String::as_str).filter(|a| !a.starts_with("--")).collect();
        let unit = words.last().copied().unwrap_or_default();
        match words[0] {
            "is-active" if self.pid(unit).is_none() => Output { code: Some(3), ..Output::default() },
            "start" => {
                self.start(unit);
                ok("")
            }
            "stop" => {
                let prefix = unit.strip_suffix('*');
                let ended = |name: &str| prefix.map_or(name == unit, |prefix| name.starts_with(prefix));
                let mut units = self.units.lock().unwrap();
                let then: Vec<_> =
                    units.iter().filter(|(name, _)| ended(name)).filter_map(|(_, u)| u.then.clone()).collect();
                units.retain(|name, _| !ended(name));
                drop(units);
                for unit in &then {
                    self.start(unit);
                }
                ok("")
            }
            "restart" => {
                self.units.lock().unwrap().remove(unit);
                self.start(unit);
                self.steam_logs("2026-12-27 22:24:42", "SuspendResumeStore - 0.5ms");
                ok("")
            }
            "show" if unit == STEAM => ok("Sun 2026-12-27 16:51:03 CET\n"),
            "show" => match self.pid(unit) {
                Some(pid) => ok(&format!("ActiveState=active\nMainPID={pid}\nNRestarts=0\nMemoryCurrent=1048576\n")),
                None => ok("ActiveState=inactive\nMainPID=0\n"),
            },
            "list-units" => {
                let units = self.units.lock().unwrap();
                let prefix = unit.trim_end_matches('*');
                let listed = units.keys().filter(|name| unit == "list-units" || name.starts_with(prefix));
                ok(&listed.map(|name| format!("{name} loaded active running\n")).collect::<String>())
            }
            _ => ok(""),
        }
    }

    fn systemd_run(&self, args: &[String]) -> Output {
        let value = |key: &str| args.iter().find_map(|a| a.strip_prefix(key));
        let mut name = value("--unit=").unwrap_or("transient.service").to_string();
        if value("--on-active=").is_some() {
            name = format!("{name}.timer");
        }
        self.start(&name);
        let mut units = self.units.lock().unwrap();
        let unit = units.get_mut(&name).unwrap();
        unit.why = value("--why=").map(String::from);
        unit.then = value("--property=ExecStopPost=").and_then(|line| line.split(' ').next_back()).map(String::from);
        ok("")
    }

    fn inhibitors(&self) -> Output {
        let units = self.units.lock().unwrap();
        let rows: Vec<_> = units
            .values()
            .filter_map(|u| Some(serde_json::json!(["sleep:idle", "deckctl", u.why.as_ref()?, "block", 1000, u.pid])))
            .collect();
        ok(&serde_json::json!({ "type": "a(ssssuu)", "data": [rows] }).to_string())
    }
}

fn ok(stdout: &str) -> Output {
    Output { code: Some(0), stdout: stdout.into(), stderr: String::new() }
}

impl Runner for FakeDeck {
    fn run(&self, cmd: &Cmd) -> Result<Output> {
        self.calls.lock().unwrap().push(cmd.line());
        Ok(match cmd.program.as_str() {
            "gamescopectl" => {
                assert_eq!(cmd.args.len(), 2, "reading a sleep convar switches the panel on");
                if self.display_broken.load(Ordering::Relaxed) {
                    return Err(Error::command("gamescopectl failed: no compositor"));
                }
                let internal = cmd.args[0] == "drm_sleep_internal_screen";
                if self.display_stuck.load(Ordering::Relaxed) {
                    if internal && cmd.args[1] == "1" {
                        self.set_panel(false);
                    }
                    return if internal { Err(Error::timeout("gamescopectl did not finish")) } else { Ok(ok("")) };
                }
                if internal {
                    self.set_panel(cmd.args[1] == "0");
                }
                ok("")
            }
            "systemctl" => self.systemctl(&cmd.args),
            "systemd-run" if self.timers_broken.load(Ordering::Relaxed) && cmd.line().contains("--on-active") => {
                return Err(Error::command("systemd-run failed: no space left"));
            }
            "systemd-run" => self.systemd_run(&cmd.args),
            "busctl" => self.inhibitors(),
            "df" => ok("Mounted on Type 1B-blocks Avail\n/home ext4 494384795648 210453397504\n"),
            "ip" => ok("2: wlan0    inet 192.0.2.10/24 brd 192.0.2.255 scope global wlan0\n"),
            other => return Err(Error::unsupported(format!("{other} is not installed"))),
        })
    }
}

/// One adopted world and one service that deckctl generates itself.
pub fn config() -> Config {
    Config::parse(&format!(
        "schema = 1\n[host.deck]\nlocal = true\n\
         [server.world]\nkind = \"command\"\nhost = \"deck\"\nunit = \"{WORLD}\"\n\
         [server.other]\nkind = \"command\"\nhost = \"deck\"\nunit = \"other.service\"\n"
    ))
    .unwrap()
}
