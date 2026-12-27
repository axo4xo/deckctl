pub mod agents;
pub mod cli;
pub mod config;
pub mod containers;
pub mod control;
pub mod deploy;
pub mod error;
pub mod files;
pub mod gateway;
pub mod history;
pub mod modes;
pub mod ops;
pub mod paths;
pub mod platform;
pub mod power;
pub mod protocol;
pub mod services;
pub mod setup;
pub mod steam;
pub mod store;
pub mod telemetry;
pub mod transport;
pub mod wake;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const COMMIT: &str = match option_env!("DECKCTL_COMMIT") {
    Some(commit) => commit,
    None => "unknown",
};
