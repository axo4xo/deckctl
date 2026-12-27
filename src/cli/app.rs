use std::path::PathBuf;
use std::time::Duration;

use serde::de::DeserializeOwned;

use super::args::Global;
use super::output;
use crate::config::{Config, HostConfig};
use crate::error::{Error, Result};
use crate::paths;
use crate::protocol::{Envelope, Request};
use crate::transport::{self, Transport};

/// Seconds a simple question may take.
pub const QUICK: u64 = 20;

/// Global options plus lazily loaded config, shared by all handlers.
pub struct App {
    pub global: Global,
    pub config_path: PathBuf,
}

impl App {
    pub fn new(global: Global) -> Result<Self> {
        let config_path = match &global.config {
            Some(path) => path.clone(),
            None => paths::config_file()?,
        };
        Ok(Self { global, config_path })
    }

    /// The same options, aimed at the host that a project or profile names.
    pub fn on(&self, host: &str) -> Self {
        let global = Global { host: Some(host.to_string()), ..self.global.clone() };
        Self { global, config_path: self.config_path.clone() }
    }

    pub fn config(&self) -> Result<Config> {
        Config::load(&self.config_path)
    }

    pub fn host(&self) -> Result<(String, HostConfig)> {
        let config = self.config()?;
        let name = config.host_name(self.global.host.as_deref())?.to_string();
        let host = config.host[&name].clone();
        Ok((name, host))
    }

    pub fn call<T: DeserializeOwned>(&self, request: Request, timeout: u64) -> Result<T> {
        let (name, host) = self.host()?;
        self.call_on(&*transport::for_host(&name, &host)?, request, timeout)
    }

    pub fn call_on<T: DeserializeOwned>(&self, transport: &dyn Transport, request: Request, timeout: u64) -> Result<T> {
        let envelope = Envelope::new(request, self.global.dry_run);
        transport::call_as(transport, &envelope, Duration::from_secs(timeout), &mut |event| {
            output::event(&event);
        })
    }

    /// For commands that hand over to another program, which knows nothing of a preview.
    pub fn refuse_dry_run(&self) -> Result<()> {
        if self.global.dry_run {
            return Err(Error::usage("this command has no dry run, nothing was changed"));
        }
        Ok(())
    }

    /// Only for text without a structure of its own.
    pub fn say(&self, message: &str) {
        self.show(&message, |m| format!("{m}\n"));
    }

    /// Prints JSON or the human view, never both.
    pub fn show<T: serde::Serialize>(&self, value: &T, human: impl FnOnce(&T) -> String) {
        if self.global.json {
            output::json(value);
        } else {
            let text = human(value);
            output::text(&text);
        }
    }
}
