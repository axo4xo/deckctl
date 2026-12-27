//! Reads T3 Code through its documented CLI. Never touches its database.
use std::net::IpAddr;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::platform::{Cmd, Machine};
use crate::protocol::{Check, Outcome};

const PROVIDERS: [&str; 2] = ["claude", "codex"];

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
        checks.push(lan(raw));
    }
    // A user service sees a much shorter PATH than a login shell, so test from there.
    let version = |tool: &str| {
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
        let text = machine.check(Cmd::new("systemd-run", args).timeout(20)).ok()?;
        Some(text.lines().next().unwrap_or_default().to_string())
    };
    checks.push(match version("git") {
        Some(git) => Check::new("t3.git", Outcome::Ok, git),
        None => Check::new("t3.git", Outcome::Warn, "git does not run in a background service"),
    });
    let providers: Vec<String> =
        PROVIDERS.iter().filter_map(|tool| Some(format!("{tool} {}", version(tool)?))).collect();
    checks.push(if providers.is_empty() {
        Check::new(
            "t3.provider",
            Outcome::Warn,
            format!("none of {} runs in a background service", PROVIDERS.join(", ")),
        )
        .fix("install one in T3 under Settings, Providers")
    } else {
        Check::new("t3.provider", Outcome::Ok, providers.join(", "))
    });
    checks
}

/// `T3CODE_HOST` wins over the LAN switch, so a loopback override closes the port either way.
fn lan(raw: &Value) -> Check {
    let host = raw.pointer("/lan/hostOverride").and_then(Value::as_str);
    let loopback = host.is_some_and(|h| h == "localhost" || h.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback()));
    match (loopback, host, raw.pointer("/lan/enabled").and_then(Value::as_bool)) {
        (true, ..) => Check::new("t3.lan", Outcome::Ok, "listens on this machine only"),
        (_, Some(host), _) => Check::new("t3.lan", Outcome::Warn, format!("T3CODE_HOST opens {host}"))
            .fix("set T3CODE_HOST=127.0.0.1 in ~/.t3/service.env"),
        (_, None, Some(false)) => Check::new("t3.lan", Outcome::Ok, "not reachable from the LAN"),
        (_, None, Some(true)) => Check::new("t3.lan", Outcome::Warn, "LAN access is on").fix("t3 up --no-lan"),
        (_, None, None) => Check::new("t3.lan", Outcome::Unknown, "t3 did not report LAN access"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_loopback_override_beats_the_lan_switch() {
        let outcome = |lan_json: Value| lan(&serde_json::json!({ "lan": lan_json })).outcome;
        let on = |host: Value| serde_json::json!({ "enabled": true, "hostOverride": host });
        assert_eq!(outcome(on("127.0.0.1".into())), Outcome::Ok);
        assert_eq!(outcome(on("0.0.0.0".into())), Outcome::Warn);
        assert_eq!(outcome(on(Value::Null)), Outcome::Warn);
        assert_eq!(outcome(serde_json::json!({ "enabled": false })), Outcome::Ok);
        assert_eq!(outcome(serde_json::json!({})), Outcome::Unknown);
    }
}
