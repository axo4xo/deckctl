//! Command definitions and dispatch. Handlers only parse, call and render.
mod app;
mod args;
mod dev;
mod dev_view;
mod docker;
mod flow;
mod net;
mod output;
mod remote;
mod run;
mod setup;
mod view;
mod wake;

use std::process::ExitCode;

use clap::Parser;

pub use app::App;
pub use args::{Cli, Command};

pub fn main() -> ExitCode {
    let cli = Cli::parse();
    let json = cli.global.json;
    match run::run(cli) {
        Ok(code) => code,
        Err(error) => {
            output::error(&error, json);
            ExitCode::from(error.kind.exit_code())
        }
    }
}
