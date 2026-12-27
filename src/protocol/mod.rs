//! Typed messages between the CLI and the installed helper. One JSON request on stdin,
//! then newline-delimited frames on stdout.
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::agents::Admission;
use crate::deploy::Release;
use crate::deploy::run::Place;
use crate::error::{Error, Result};
use crate::modes::Action;
use crate::modes::jobs::Job;
use crate::modes::state::Session;
use crate::services::State;
use crate::telemetry::Snapshot;

/// Bump on any incompatible change to `Request` or `Frame`.
pub const PROTOCOL: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Envelope {
    pub protocol: u32,
    pub client: String,
    #[serde(default)]
    pub dry_run: bool,
    pub request: Request,
}

impl Envelope {
    pub fn new(request: Request, dry_run: bool) -> Self {
        Self { protocol: PROTOCOL, client: crate::VERSION.into(), dry_run, request }
    }

    pub fn check_version(&self) -> Result<()> {
        if self.protocol == PROTOCOL {
            return Ok(());
        }
        Err(Error::protocol(format!(
            "client {} speaks protocol {}, this helper {} speaks {PROTOCOL}",
            self.client,
            self.protocol,
            crate::VERSION
        ))
        .hint("run `deckctl bootstrap` to install the matching version"))
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", content = "args", rename_all = "kebab-case")]
pub enum Request {
    Hello,
    Status,
    Doctor,
    Processes { limit: usize },

    Submit { key: String, action: Action },
    Jobs,
    Job { id: String },
    Follow { id: String },
    DisplayOn,
    Recover,
    Sleep,
    SuspendCount,

    WakeInspect,
    WakeSetup { interface: Option<String>, reconnect: bool },
    WakeRestore,
    GatewayKey,
    Leases,

    ServerLogs { server: String, follow: bool, lines: u32 },
    ServerStats { server: String },
    Backups { server: String },
    Restore { server: String, id: Option<String> },

    Agents,
    AgentAdmission { admission: Admission },
    AgentDeploy { key: String, directory: String, argv: Vec<String> },
    AgentLogs { unit: String, follow: bool },
    T3Status,
    T3Doctor,

    Apps,
    Launch { appid: u64 },
    Quit { appid: u64 },
    Screenshots { limit: usize },
    Proton { appid: u64 },
    ControlInstall,
    Shortcuts,
    SteamAdd { project: String },
    SaveBackup { appid: u64 },
    SaveBackups { appid: u64 },
    SaveRestore { appid: u64, id: String, accept_cloud: bool },
    Capture,
    Containers,

    ReleasePrepare { release: Release },
    ReleaseActivate { release: Release, keep: usize },
    ReleaseRollback { project: String },
    Releases { project: String },
    Run { project: String, place: Option<Place> },
    RunStop { project: String },
    RunLogs { project: String, follow: bool, lines: u32 },
}

impl Request {
    /// Runs until the client goes away, so the helper must notice when it does.
    pub fn is_stream(&self) -> bool {
        matches!(
            self,
            Request::Follow { .. } | Request::ServerLogs { .. } | Request::AgentLogs { .. } | Request::RunLogs { .. }
        )
    }
}

/// Everything `status` shows in one round trip.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Overview {
    pub snapshot: Snapshot,
    /// What the user asked deckctl for, next to what the probes see.
    pub session: Session,
    pub services: Vec<State>,
    pub active_jobs: Vec<Job>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerStats {
    pub state: State,
    pub ping: Option<crate::services::minecraft::Ping>,
    /// Server's own tick report, as printed by the game.
    pub ticks: Option<String>,
    pub player_list: Option<String>,
    pub problem: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Level {
    Info,
    Warn,
    Error,
    /// Log content for stdout, not progress.
    Output,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Event {
    pub at: i64,
    pub level: Level,
    pub message: String,
}

impl Event {
    pub fn new(level: Level, message: impl Into<String>) -> Self {
        Self { at: crate::store::now(), level, message: message.into() }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "frame", rename_all = "kebab-case")]
pub enum Frame {
    Event { event: Event },
    Done { data: Value },
    Failed { error: Error },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Hello {
    pub version: String,
    pub commit: String,
    pub protocol: u32,
    pub identity: crate::telemetry::Identity,
}

/// One line of `doctor` output, produced on either machine.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Check {
    pub id: String,
    pub outcome: Outcome,
    pub detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fix: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Outcome {
    Ok,
    Warn,
    Fail,
    Unknown,
}

impl Check {
    pub fn new(id: &str, outcome: Outcome, detail: impl Into<String>) -> Self {
        Self { id: id.into(), outcome, detail: detail.into(), fix: None }
    }

    pub fn fix(mut self, fix: impl Into<String>) -> Self {
        self.fix = Some(fix.into());
        self
    }
}
