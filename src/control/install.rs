//! Puts Deck Control into the desktop menu and, through SteamOS's own tool, into Steam.
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::platform::Machine;
use crate::{steam, store};

pub const NAME: &str = "Deck Control";
const LAUNCHER: &str = "deckctl/control/launch";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Installed {
    pub desktop_file: String,
    /// False when the entry already existed.
    pub added_to_steam: bool,
    /// Why Steam does not have it. The desktop entry works either way.
    pub steam_problem: Option<String>,
}

fn launcher(machine: &Machine) -> PathBuf {
    machine.home.join(".local/share").join(LAUNCHER)
}

fn desktop_file(machine: &Machine) -> PathBuf {
    machine.home.join(".local/share/applications/deckctl-control.desktop")
}

/// Steam runs Deck Control like a game. It must not count as one, or it could never go dark.
pub fn is_own_launcher(command_line: &[u8]) -> bool {
    command_line.windows(LAUNCHER.len()).any(|part| part == LAUNCHER.as_bytes())
}

pub fn install(machine: &Machine) -> Result<Installed> {
    let script = launcher(machine);
    store::write_atomic(&script, include_bytes!("../../deploy/control-launch.sh"))?;
    std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755))
        .map_err(|e| Error::io(script.display(), e))?;
    let desktop = desktop_file(machine);
    steam::write_desktop_file(&desktop, NAME, "Host, work headless or return to Steam", &script)?;
    let (added_to_steam, steam_problem) = match steam::register(machine, NAME, &desktop) {
        Ok(added) => (added, None),
        Err(error) => (false, Some(error.message)),
    };
    Ok(Installed { desktop_file: desktop.display().to_string(), added_to_steam, steam_problem })
}

/// Steam offers no way to remove an entry from outside, so that one stays until its owner removes it.
pub fn uninstall(machine: &Machine) -> Result<()> {
    for path in [desktop_file(machine), launcher(machine)] {
        if path.exists() {
            std::fs::remove_file(&path).map_err(|e| Error::io(path.display(), e))?;
        }
    }
    Ok(())
}
