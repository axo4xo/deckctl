//! Non-Steam entries. Reads Steam's binary list, and adds entries only through SteamOS's own tool.
use std::path::Path;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::platform::{Cmd, Machine, list};
use crate::store;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Shortcut {
    pub appid: u32,
    pub name: String,
    pub exe: String,
}

impl Shortcut {
    /// The 64-bit ID that `steam://rungameid/` expects for non-Steam entries.
    pub fn game_id(&self) -> u64 {
        (u64::from(self.appid) << 32) | 0x0200_0000
    }
}

pub fn shortcuts(machine: &Machine) -> Vec<Shortcut> {
    list(&super::root(machine).join("userdata"))
        .iter()
        .filter_map(|user| std::fs::read(user.join("config/shortcuts.vdf")).ok())
        .flat_map(|bytes| parse(&bytes))
        .collect()
}

pub fn shortcut(machine: &Machine, name: &str) -> Option<Shortcut> {
    shortcuts(machine).into_iter().find(|s| s.name == name)
}

/// Returns false when the entry was already there, so repeating this never duplicates it.
pub fn register(machine: &Machine, name: &str, desktop_file: &Path) -> Result<bool> {
    if shortcut(machine, name).is_some() {
        return Ok(false);
    }
    let path = desktop_file.to_string_lossy();
    let args = ["--user", "--quiet", "--collect", "--wait", "--", "steamos-add-to-steam", &path];
    machine.check(Cmd::new("systemd-run", args).timeout(30))?;
    let deadline = Instant::now() + Duration::from_secs(15);
    while shortcut(machine, name).is_none() {
        if Instant::now() >= deadline {
            return Err(Error::timeout("Steam accepted the request but has not listed the entry yet")
                .hint("look for it under Non-Steam in the library, or add it from Desktop Mode"));
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    Ok(true)
}

/// `program` and `arguments` must not need quoting, so callers pass a generated script.
pub fn write_desktop_file(path: &Path, name: &str, comment: &str, program: &Path) -> Result<()> {
    let program = program.to_string_lossy();
    if program.contains(|c: char| c.is_whitespace() || "\"'\\$`%".contains(c)) {
        return Err(Error::unsupported(format!("{program} cannot be used in a desktop file")));
    }
    let text = format!(
        "[Desktop Entry]\nType=Application\nName={name}\nComment={comment}\nExec={program}\n\
         Icon=input-gaming\nTerminal=false\nCategories=Game;\n"
    );
    store::write_atomic(path, text.as_bytes())
}

/// Entries without an ID are placeholders that Steam cannot start either.
/// Fields: 0 = nested map, 1 = string, 2 = 32-bit number, 8 = end of map.
fn parse(bytes: &[u8]) -> Vec<Shortcut> {
    let mut found = Vec::new();
    let mut current = Shortcut { appid: 0, name: String::new(), exe: String::new() };
    let mut at = 0;
    let text = |at: &mut usize| -> Option<String> {
        let length = bytes.get(*at..)?.iter().position(|b| *b == 0)?;
        let value = String::from_utf8_lossy(&bytes[*at..*at + length]).into_owned();
        *at += length + 1;
        Some(value)
    };
    let mut depth = 0;
    while let Some(kind) = bytes.get(at).copied() {
        at += 1;
        if kind == 8 {
            // Entries sit two levels deep: shortcuts > "0" > fields.
            if depth == 2 && current.appid != 0 && !current.name.is_empty() {
                found.push(current.clone());
            }
            depth -= 1;
            if depth < 0 {
                break;
            }
            continue;
        }
        let Some(key) = text(&mut at) else { break };
        match kind {
            0 => {
                depth += 1;
                if depth == 2 {
                    current = Shortcut { appid: 0, name: String::new(), exe: String::new() };
                }
            }
            1 => {
                let Some(value) = text(&mut at) else { break };
                match (depth, key.to_ascii_lowercase().as_str()) {
                    (2, "appname") => current.name = value,
                    (2, "exe") => current.exe = value,
                    _ => {}
                }
            }
            2 => {
                let Some(raw) = bytes.get(at..at + 4) else { break };
                at += 4;
                if depth == 2 && key.eq_ignore_ascii_case("appid") {
                    current.appid = u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]);
                }
            }
            _ => break,
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn binary_shortcuts() {
        let mut bytes = b"\x00shortcuts\x00".to_vec();
        for (index, name) in ["Deck Control", "Other"].iter().enumerate() {
            bytes.extend(format!("\x00{index}\x00\x02appid\x00").bytes());
            bytes.extend([0x01, 0x02, 0x03, 0x80 + index as u8]);
            bytes.extend(format!("\x01AppName\x00{name}\x00\x01Exe\x00\"/x y\"\x00\x00tags\x00\x01").bytes());
            bytes.extend(b"0\x00tag\x00\x08\x08");
        }
        bytes.extend([8, 8]);
        let found = parse(&bytes);
        assert_eq!(found.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["Deck Control", "Other"]);
        assert_eq!((found[0].appid, found[0].exe.as_str()), (0x8003_0201, "\"/x y\""));
        assert_eq!(found[0].game_id(), 0x8003_0201_0200_0000);
    }

    proptest! {
        #[test]
        fn damaged_files_do_not_panic(bytes in proptest::collection::vec(any::<u8>(), 0..200)) {
            parse(&bytes);
        }
    }
}
