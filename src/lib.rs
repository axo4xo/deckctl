pub mod cli;
pub mod config;
pub mod error;
pub mod ops;
pub mod paths;
pub mod platform;
pub mod protocol;
pub mod setup;
pub mod store;
pub mod telemetry;
pub mod transport;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const COMMIT: &str = match option_env!("DECKCTL_COMMIT") {
    Some(commit) => commit,
    None => "unknown",
};
