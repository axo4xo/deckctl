//! Reads T3 Code through its documented CLI. Never touches its database.
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::platform::{Cmd, Machine};
use crate::protocol::{Check, Outcome};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct T3Status {
    pub installed: bool,
    pub version: Option<String>,
    pub ready: bool,
    pub detail: String,
    /// Untouched output of `t3 status --json`.
    pub raw: Option<Value>,
}

fn binary(machine: &Machine) -> Option<String> {
    let path = machine.home.join(".local/bin/t3");
    path.exists().then(|| path.to_string_lossy().into_owned())
}

pub fn status(machine: &Machine) -> T3Status {
    let missing =
        |detail: &str| T3Status { installed: false, version: None, ready: false, detail: detail.into(), raw: None };
    let Some(t3) = binary(machine) else { return missing("T3 Code is not installed") };
    let version = machine.check(Cmd::new(&t3, ["--version"])).ok().map(|v| v.trim().to_string());
    let raw: Option<Value> = machine
        .check(Cmd::new(&t3, ["status", "--json"]).timeout(20))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok());
    let flag = |path: &str| raw.as_ref().and_then(|v| v.pointer(path)).and_then(Value::as_bool);
    let problems: Vec<&str> = [
        (flag("/service/installed") != Some(true), "the background service is not installed"),
        (flag("/connect/enabled") != Some(true), "T3 Connect is not enabled"),
        (flag("/connect/revoked") == Some(true), "T3 Connect access was revoked"),
    ]
    .into_iter()
    .filter_map(|(bad, text)| bad.then_some(text))
    .collect();
    T3Status {
        installed: true,
        version,
        ready: raw.is_some() && problems.is_empty(),
        detail: if raw.is_none() {
            "t3 status gave no JSON".into()
        } else if problems.is_empty() {
            "service and Connect are set up".into()
        } else {
            problems.join(", ")
        },
        raw,
    }
}

pub fn doctor(machine: &Machine) -> Vec<Check> {
    let status = status(machine);
    let mut checks = vec![match (&status.version, status.ready) {
        (Some(version), true) => Check::new("t3", Outcome::Ok, format!("{version}, {}", status.detail)),
        (Some(version), false) => {
            Check::new("t3", Outcome::Warn, format!("{version}, {}", status.detail)).fix("t3 up --connect --no-lan")
        }
        (None, _) => Check::new("t3", Outcome::Warn, status.detail.clone()),
    }];
    if let Some(raw) = &status.raw {
        let lan = raw.pointer("/lan/enabled").and_then(Value::as_bool);
        checks.push(match lan {
            Some(false) => Check::new("t3.lan", Outcome::Ok, "not reachable from the LAN"),
            Some(true) => Check::new("t3.lan", Outcome::Warn, "LAN access is on").fix("t3 up --no-lan"),
            None => Check::new("t3.lan", Outcome::Unknown, "t3 did not report LAN access"),
        });
    }
    // A user service sees a much shorter PATH than a login shell, so test from there.
    for tool in ["git", "claude"] {
        let args = [
            "--user",
            "--quiet",
            "--pipe",
            "--wait",
            "--collect",
            "--property=Environment=PATH=%h/.local/bin:/usr/local/bin:/usr/bin",
            tool,
            "--version",
        ];
        checks.push(match machine.check(Cmd::new("systemd-run", args).timeout(20)) {
            Ok(version) => Check::new(
                &format!("t3.tool.{tool}"),
                Outcome::Ok,
                version.lines().next().unwrap_or_default().to_string(),
            ),
            Err(_) => Check::new(
                &format!("t3.tool.{tool}"),
                Outcome::Warn,
                format!("{tool} does not run in a background service"),
            ),
        });
    }
    checks
}
