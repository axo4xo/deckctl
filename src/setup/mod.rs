//! Getting from an empty config to a working installation.
mod bootstrap;
mod connect;

pub use bootstrap::{Bootstrap, Plan, bootstrap, rollback, uninstall};
pub use connect::{Facts, connect, init, probe};
