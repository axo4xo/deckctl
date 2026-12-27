//! Typed messages between the CLI and the installed helper. One JSON request on stdin,
//! then newline-delimited frames on stdout.
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::{Error, Result};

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
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Level {
    Info,
    Warn,
    Error,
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
