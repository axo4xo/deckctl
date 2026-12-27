use std::path::PathBuf;

use clap::{Args, Parser, Subcommand};

use crate::deploy::run::Place;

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
    /// Your docker command, running containers and builds on the Deck
    ///
    /// Everything after `docker` goes to the docker command on this machine, with Podman on the Deck
    /// behind it. Folders in `-v` are folders on the Deck. `-p 8080:80` is open to the Deck's network,
    /// `-p 127.0.0.1:8080:80` is not. Containers do not keep the Deck awake.
    #[command(disable_help_flag = true)]
    Docker {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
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
    /// Keep the Deck awake with every display off
    Headless(Start),
    /// Start or reuse a server, verify it, then go headless
    Host {
        #[arg(default_value = "minecraft")]
        server: String,
        #[command(flatten)]
        start: Start,
    },
    /// Accept agent jobs, then go headless
    Work(Start),
    /// Back to a visible Gaming Mode. Servers and jobs keep running
    Play(Start),
    /// Visible Desktop Mode. Servers and jobs keep running
    Desktop(Start),
    /// Switch between presets
    Mode { preset: Preset },
    /// Control the screen without touching anything else
    Display {
        #[command(subcommand)]
        command: DisplayCommand,
    },
    /// End the session: close routes, save and stop its servers, allow sleep
    Down {
        /// Seconds of warning for connected players
        #[arg(long, default_value_t = 30)]
        countdown: u64,
        /// Also stop servers that already ran before the session
        #[arg(long)]
        include_reused: bool,
    },
    /// Get a usable screen back, whatever state things are in
    Recover {
        #[command(subcommand)]
        command: Option<RecoverCommand>,
    },
    /// Suspend the Deck, unless something still needs it
    Sleep,
    /// Wake the Deck and wait until it really answers
    Wake {
        #[command(subcommand)]
        command: Option<WakeCommand>,
    },
    /// Recent operations, or one of them
    Jobs { id: Option<String> },
    /// Log of a job or a running project, the newest job by default
    Logs {
        /// Job ID or project name
        id: Option<String>,
        /// Reattach and follow until the job ends
        #[arg(long, short)]
        follow: bool,
    },
    /// Manage a configured server without touching the screen
    Server {
        #[command(subcommand)]
        command: ServerCommand,
    },
    /// Shortcut for `server <command> minecraft`
    Mc {
        #[command(subcommand)]
        command: McCommand,
    },
    /// Public routes and latency
    Net {
        #[command(subcommand)]
        command: NetCommand,
    },
    /// Background jobs that deckctl runs on the Deck
    Agents {
        #[command(subcommand)]
        command: AgentsCommand,
    },
    /// T3 Code on the Deck
    T3 {
        #[command(subcommand)]
        command: T3Command,
    },
    /// Installed games
    Games {
        /// Include Proton and the Steam runtimes
        #[arg(long)]
        all: bool,
    },
    /// Start a game through Steam and check that it runs
    Launch { appid: u64 },
    /// Stop a deployed project, or ask a game to quit
    Stop {
        /// Project name or Steam app ID
        target: String,
    },
    /// Games that Steam is downloading or updating
    Downloads,
    /// Open the controller menu. Runs on the Deck itself
    Control,
    /// Steam entries for deckctl's own programs
    Steam {
        #[command(subcommand)]
        command: SteamCommand,
    },
    /// Versioned copies of a game's saves
    Saves {
        #[command(subcommand)]
        command: SavesCommand,
    },
    /// Newest Steam screenshots
    Screenshots {
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// Proton prefix and logs of a game
    Proton {
        #[command(subcommand)]
        command: ProtonCommand,
    },
    /// Copy a file or folder to the host: push ./build/ deck:~/Games/test-build/
    Push { from: String, to: String },
    /// Copy a file or folder from the host: pull deck:~/Captures/ ./captures/
    Pull { from: String, to: String },
    /// Run a named sync profile. Deletions need --yes
    Sync {
        profile: String,
        /// Accept the deletions that the preview lists
        #[arg(long)]
        yes: bool,
    },
    /// Build a project here and activate it on the Deck as a versioned release
    Deploy {
        project: String,
        /// Build and deploy again whenever a source file changes
        #[arg(long, conflicts_with_all = ["rev", "rollback"])]
        watch: bool,
        /// Build this Git revision in a temporary checkout
        #[arg(long)]
        rev: Option<String>,
        /// Start it afterwards
        #[arg(long)]
        run: bool,
        /// Activate the previous release again
        #[arg(long, conflicts_with_all = ["rev", "run"])]
        rollback: bool,
    },
    /// Releases of a project on the Deck
    Releases { project: String },
    /// Start a deployed project, or copy and start a local Linux program
    Run {
        /// Project name or path to a program
        target: String,
        /// Where it runs. Chosen from the active session by default
        #[arg(long = "in", value_name = "PLACE")]
        place: Option<Place>,
    },
    /// Measure real frame times of the active release
    #[command(args_conflicts_with_subcommands = true)]
    Benchmark {
        #[command(subcommand)]
        command: Option<BenchmarkCommand>,
        #[arg(required = true)]
        project: Option<String>,
        /// Seconds to measure
        #[arg(long, default_value_t = 60)]
        duration: u64,
        #[arg(long = "in", value_name = "PLACE")]
        place: Option<Place>,
    },
    /// Take a picture of the screen and copy it here
    Capture {
        #[arg(default_value = "./captures")]
        directory: PathBuf,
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
    Job {
        id: String,
    },
    Restore {
        generation: u64,
    },
    Guard,
    /// Forced command of the Deck's key on the gateway
    Route,
    /// Forced command of the Mac's key on a wake relay
    WakeRelay,
}

#[derive(Debug, Clone, Copy, Args)]
pub struct Start {
    /// Wake the Deck first if it is asleep
    #[arg(long)]
    pub wake: bool,
    /// Print the job ID and return, instead of following the job
    #[arg(long)]
    pub detach: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Preset {
    /// Same as `play`
    Gaming,
    /// Same as `host minecraft`
    Server,
    /// Same as `work`
    Development,
    /// Gaming Mode, no new agent work, battery first
    Portable,
    /// Stay awake only while something plays
    Media,
}

#[derive(Debug, Subcommand)]
pub enum DisplayCommand {
    /// Switch the screen on now
    #[command(alias = "restore")]
    On,
    /// Show every output as the kernel sees it
    Status,
}

#[derive(Debug, Subcommand)]
pub enum RecoverCommand {
    /// Go dark for 30 seconds and prove that a button brings the screen back
    Test,
}

#[derive(Debug, Subcommand)]
pub enum WakeCommand {
    /// Inspect the wake path, or show the last known one
    Doctor,
    /// Enable wake on one adapter and save the sender settings
    Setup {
        #[arg(long)]
        interface: Option<String>,
        /// Reconnect the network now, so the setting takes effect
        #[arg(long)]
        reconnect: bool,
    },
    /// Put the Deck's original wake settings back
    Restore,
    /// Suspend and wake the Deck once, with someone next to it
    Test {
        /// Seconds of real sleep before the wake request
        #[arg(long, default_value_t = 60)]
        asleep: u64,
        /// Confirms that somebody can press the power button if the wake fails
        #[arg(long)]
        i_can_press_the_button: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum ServerCommand {
    /// Start it and wait until it answers
    Start { name: String },
    /// Announce, save and stop
    Stop {
        name: String,
        #[arg(long, default_value_t = 30)]
        countdown: u64,
    },
    /// Announce, save, stop and start again
    Restart {
        name: String,
        #[arg(long, default_value_t = 30)]
        countdown: u64,
    },
    /// All servers, or one
    Status { name: Option<String> },
    /// Newest log lines
    Logs {
        name: String,
        #[arg(long, short)]
        follow: bool,
        #[arg(long, default_value_t = 50)]
        lines: u32,
    },
    /// Memory, tick time and ping
    Stats { name: String },
    /// Who is online
    Players { name: String },
    /// Consistent backup while the server keeps running
    Backup { name: String },
    /// List the backups
    Backups { name: String },
    /// Unpack a backup into a separate directory and check it
    Restore { name: String, id: Option<String> },
}

#[derive(Debug, Subcommand)]
pub enum McCommand {
    Start,
    Stop {
        #[arg(long, default_value_t = 30)]
        countdown: u64,
    },
    Restart {
        #[arg(long, default_value_t = 30)]
        countdown: u64,
    },
    Status,
    Logs {
        #[arg(long, short)]
        follow: bool,
        #[arg(long, default_value_t = 50)]
        lines: u32,
    },
    Stats,
    Players,
    Backup,
    Backups,
    Restore {
        id: Option<String>,
    },
}

impl McCommand {
    pub fn into_server(self) -> ServerCommand {
        let name = "minecraft".to_string();
        match self {
            McCommand::Start => ServerCommand::Start { name },
            McCommand::Stop { countdown } => ServerCommand::Stop { name, countdown },
            McCommand::Restart { countdown } => ServerCommand::Restart { name, countdown },
            McCommand::Status => ServerCommand::Status { name: Some(name) },
            McCommand::Logs { follow, lines } => ServerCommand::Logs { name, follow, lines },
            McCommand::Stats => ServerCommand::Stats { name },
            McCommand::Players => ServerCommand::Players { name },
            McCommand::Backup => ServerCommand::Backup { name },
            McCommand::Backups => ServerCommand::Backups { name },
            McCommand::Restore { id } => ServerCommand::Restore { name, id },
        }
    }
}

#[derive(Debug, Subcommand)]
pub enum NetCommand {
    /// What is configured and what is open
    Status,
    /// Create the Deck's gateway key and print what to run on the gateway
    Setup,
    /// Check an address the way a player reaches it
    Test {
        address: Option<String>,
        #[arg(long, default_value_t = 5)]
        count: u32,
    },
    /// Open the public route of a server
    Expose { server: String },
    /// Close the public route of a server
    Hide { server: String },
}

#[derive(Debug, Subcommand)]
pub enum AgentsCommand {
    /// Admission, limits and running jobs
    #[command(alias = "top", alias = "limits")]
    Status,
    /// Log of a background job
    Logs {
        unit: String,
        #[arg(long, short)]
        follow: bool,
    },
    /// Accept new jobs
    Enable,
    /// Refuse new jobs
    Disable,
    /// Finish running jobs, refuse new ones
    Drain,
    /// Run a command as a limited background job
    Deploy {
        /// Working directory on the Deck
        #[arg(long, default_value = "~")]
        directory: String,
        #[arg(last = true, required = true)]
        command: Vec<String>,
    },
}

#[derive(Debug, Subcommand)]
pub enum T3Command {
    Status,
    Doctor,
}

#[derive(Debug, Subcommand)]
pub enum BenchmarkCommand {
    /// Compare the newest results of two Git revisions
    Compare { project: String, before: String, after: String },
    /// Recorded results
    List { project: String },
}

#[derive(Debug, Subcommand)]
pub enum SteamCommand {
    /// Add the Deck Control menu to Steam and to the desktop
    Setup,
    /// Non-Steam entries in the library
    Shortcuts,
    /// Add a deployed project, so Gaming Mode can show it
    Add { project: String },
}

#[derive(Debug, Subcommand)]
pub enum SavesCommand {
    /// Copy the current saves
    Backup { appid: u64 },
    /// Copies made so far
    List { appid: u64 },
    /// Put an older copy back. The current saves are copied first
    Restore {
        appid: u64,
        id: String,
        /// The game uses Steam Cloud and may ask which version to keep
        #[arg(long)]
        accept_cloud_conflict: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum ProtonCommand {
    /// Where the game's Windows files live
    Prefix { appid: u64 },
    /// The log written with PROTON_LOG=1
    Logs { appid: u64 },
}
