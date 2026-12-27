use serde::{Deserialize, Serialize};

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    Usage,
    Config,
    Unreachable,
    HostKey,
    Auth,
    Refused,
    Unsupported,
    Timeout,
    NotFound,
    Protocol,
    Command,
    Io,
}

impl Kind {
    /// Stable exit codes, documented in the README.
    pub fn exit_code(self) -> u8 {
        match self {
            Kind::Usage => 2,
            Kind::Config => 3,
            Kind::Unreachable => 4,
            Kind::HostKey | Kind::Auth => 5,
            Kind::Refused => 6,
            Kind::Unsupported => 7,
            Kind::Timeout => 8,
            Kind::NotFound => 9,
            Kind::Protocol | Kind::Command | Kind::Io => 1,
        }
    }
}

/// One error shape for local failures and for errors received over the wire.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[error("{message}")]
pub struct Error {
    pub kind: Kind,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

impl Error {
    pub fn new(kind: Kind, message: impl Into<String>) -> Self {
        Self { kind, message: message.into(), hint: None }
    }

    pub fn hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }

    pub fn io(context: impl std::fmt::Display, source: std::io::Error) -> Self {
        Self::new(Kind::Io, format!("{context}: {source}"))
    }
}

macro_rules! constructors {
    ($($name:ident => $kind:ident),* $(,)?) => {
        impl Error {
            $(pub fn $name(message: impl Into<String>) -> Self { Self::new(Kind::$kind, message) })*
        }
    };
}

constructors! {
    usage => Usage, config => Config, unreachable => Unreachable, refused => Refused,
    unsupported => Unsupported, timeout => Timeout, not_found => NotFound,
    protocol => Protocol, command => Command,
}

impl From<serde_json::Error> for Error {
    fn from(error: serde_json::Error) -> Self {
        Self::protocol(format!("invalid JSON: {error}"))
    }
}
