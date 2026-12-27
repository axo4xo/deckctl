use std::path::PathBuf;

use clap::{Args, Parser, Subcommand};

#[derive(Debug, Parser)]
#[command(name = "deckctl", version, about = "Manage your Steam Deck as a handheld, server and agent host")]
#[command(propagate_version = true, arg_required_else_help = true)]
pub struct Cli {
    #[command(flatten)]
    pub global: Global,
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Clone, Args)]
pub struct Global {
    /// Print one stable JSON document on stdout
    #[arg(long, global = true)]
    pub json: bool,
    /// Show what would change without changing it or sending wake packets
    #[arg(long, global = true)]
    pub dry_run: bool,
    /// Host from the config, instead of default_host
    #[arg(long, global = true, value_name = "NAME")]
    pub host: Option<String>,
    /// Config file, instead of ~/.config/deckctl/config.toml
    #[arg(long, global = true, value_name = "PATH", env = "DECKCTL_CONFIG")]
    pub config: Option<PathBuf>,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Show the version here and on the host
    Version,
    /// Create an empty local config
    Init,
    /// Select and validate an SSH target
    Connect {
        name: String,
        /// SSH alias or user@host, already trusted in known_hosts
        #[arg(long)]
        ssh: Option<String>,
        /// SSH alias of the public gateway
        #[arg(long)]
        gateway: Option<String>,
    },
    /// Install or update the helper on the host
    Bootstrap {
        /// Linux build to install, instead of the one from scripts/build.sh
        #[arg(long)]
        binary: Option<PathBuf>,
        /// Also let user services outlive the login session
        #[arg(long)]
        linger: bool,
        /// Switch back to the previous release
        #[arg(long, conflicts_with_all = ["binary", "linger"])]
        rollback: bool,
    },
    /// Remove the helper from the host
    Uninstall {
        /// Also remove deckctl's state and config on the host
        #[arg(long)]
        purge: bool,
    },
    /// One overview of the host
    Status,
    /// Check the setup on both machines
    Doctor,
    /// Open a shell on the host, or run a command after --
    Ssh {
        #[arg(last = true)]
        command: Vec<String>,
    },
    /// Live overview
    Top {
        #[arg(long, default_value_t = 2)]
        interval: u64,
    },
    /// Every sensor reading
    Sensors,
    /// Charge, power draw and health
    Battery,
    /// Free space per filesystem
    Storage,
    /// Busiest processes
    Processes {
        #[arg(long, default_value_t = 15)]
        limit: usize,
    },
    /// Fan readings. Control stays with SteamOS
    Fan {
        #[command(subcommand)]
        command: FanCommand,
    },
    /// Print a shell completion script
    Completions { shell: clap_complete::Shell },
    #[command(hide = true)]
    Internal {
        #[command(subcommand)]
        command: InternalCommand,
    },
}

#[derive(Debug, Subcommand)]
pub enum FanCommand {
    /// Sample fan speed and temperatures
    Monitor {
        #[arg(long, default_value_t = 2)]
        interval: u64,
        /// Stop after this many samples
        #[arg(long)]
        samples: Option<u64>,
    },
}

/// Entry points for other parts of deckctl, not for people.
#[derive(Debug, Subcommand)]
pub enum InternalCommand {
    Rpc,
    Selftest,
    MergeConfig,
    Teardown,
}
