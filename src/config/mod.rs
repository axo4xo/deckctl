//! Versioned TOML configuration. Every field is validated before any command uses it.
mod edit;
mod model;
mod net;

use std::path::Path;

pub use edit::Editor;
pub use model::*;
pub use net::{Cidr, MacAddr};

use crate::error::{Error, Result};
use crate::{paths, store};

pub const SCHEMA: u32 = 1;

impl Config {
    pub fn parse(text: &str) -> Result<Self> {
        let config: Config =
            toml::from_str(text).map_err(|e| Error::config(format!("invalid config: {e}")))?;
        config.validate()?;
        Ok(config)
    }

    pub fn load(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => {
                Error::config(format!("no config at {}", path.display()))
                    .hint("run `deckctl init`, then `deckctl connect deck --ssh <alias>`")
            }
            _ => Error::io(path.display(), e),
        })?;
        Self::parse(&text)
    }

    pub fn load_default() -> Result<Self> {
        Self::load(&paths::config_file()?)
    }

    pub fn to_toml(&self) -> Result<String> {
        toml::to_string_pretty(self).map_err(|e| Error::config(format!("cannot write config: {e}")))
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        self.validate()?;
        store::write_atomic(path, self.to_toml()?.as_bytes())
    }

    pub fn validate(&self) -> Result<()> {
        if self.schema != SCHEMA {
            return Err(Error::config(format!(
                "config schema {} is not supported, this build reads schema {SCHEMA}",
                self.schema
            )));
        }
        for (name, host) in &self.host {
            check_name("host", name)?;
            host.validate().map_err(|e| e.within(&format!("host.{name}")))?;
        }
        if let Some(default) = &self.default_host
            && !self.host.contains_key(default)
        {
            return Err(Error::config(format!("default_host \"{default}\" has no [host.{default}]")));
        }
        for (name, server) in &self.server {
            check_name("server", name)?;
            server.validate().map_err(|e| e.within(&format!("server.{name}")))?;
            self.known_host(&server.host, &format!("server.{name}.host"))?;
        }
        for (name, project) in &self.project {
            check_name("project", name)?;
            project.validate().map_err(|e| e.within(&format!("project.{name}")))?;
            self.known_host(&project.host, &format!("project.{name}.host"))?;
        }
        for (name, sync) in &self.sync {
            check_name("sync", name)?;
            self.known_host(&sync.host, &format!("sync.{name}.host"))?;
        }
        if let Some(agents) = &self.agents {
            agents.validate().map_err(|e| e.within("agents"))?;
        }
        Ok(())
    }

    fn known_host(&self, host: &str, field: &str) -> Result<()> {
        if self.host.contains_key(host) {
            return Ok(());
        }
        Err(Error::config(format!("{field} refers to unknown host \"{host}\"")))
    }

    pub fn host_name<'a>(&'a self, requested: Option<&'a str>) -> Result<&'a str> {
        let name = requested.or(self.default_host.as_deref()).ok_or_else(|| {
            Error::config("no host selected").hint("set default_host or pass --host")
        })?;
        self.host
            .get_key_value(name)
            .map(|(key, _)| key.as_str())
            .ok_or_else(|| Error::config(format!("unknown host \"{name}\"")))
    }

    pub fn server(&self, name: &str) -> Result<&ServerConfig> {
        self.server.get(name).ok_or_else(|| {
            let known: Vec<_> = self.server.keys().map(String::as_str).collect();
            Error::not_found(format!("no server named \"{name}\""))
                .hint(format!("configured servers: {}", known.join(", ")))
        })
    }

    /// The part of this config that host `name` needs to act on its own.
    pub fn for_host(&self, name: &str) -> Result<Config> {
        let host = self.host.get(name).ok_or_else(|| Error::config("unknown host"))?;
        let mine = |target: &str| target == name;
        Ok(Config {
            schema: SCHEMA,
            default_host: Some(name.to_string()),
            host: [(
                name.to_string(),
                HostConfig {
                    ssh: String::new(),
                    local: true,
                    gateway: host.gateway.clone(),
                    ..HostConfig::default()
                },
            )]
            .into(),
            server: self.server.iter().filter(|(_, s)| mine(&s.host)).map(own).collect(),
            agents: self.agents.clone(),
            project: Default::default(),
            sync: Default::default(),
        })
    }
}

fn own<K: Clone, V: Clone>((key, value): (&K, &V)) -> (K, V) {
    (key.clone(), value.clone())
}

impl Error {
    fn within(mut self, section: &str) -> Self {
        self.message = format!("[{section}] {}", self.message);
        self
    }
}

/// Names end up in unit names and file names, so keep them boring.
pub fn check_name(what: &str, name: &str) -> Result<()> {
    let valid = !name.is_empty()
        && name.len() <= 32
        && name.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
        && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "-_".contains(c));
    if valid {
        return Ok(());
    }
    Err(Error::config(format!(
        "{what} name \"{name}\" must be 1 to 32 characters of a-z, 0-9, - or _"
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXAMPLE: &str = include_str!("../../examples/config.toml");

    #[test]
    fn the_example_is_valid_and_round_trips() {
        let config = Config::parse(EXAMPLE).unwrap();
        assert_eq!(Config::parse(&config.to_toml().unwrap()).unwrap(), config);
    }

    #[test]
    fn a_host_only_receives_what_it_needs() {
        let config = Config::parse(EXAMPLE).unwrap();
        let deck = config.for_host("deck").unwrap();
        deck.validate().unwrap();
        assert!(deck.host["deck"].local);
        assert!(deck.host["deck"].wake.mac.is_none());
        assert!(deck.project.is_empty());
        assert!(deck.server.contains_key("minecraft"));
    }

    #[test]
    fn invalid_configs_are_rejected() {
        let cases = [
            ("schema = 2", "schema 2"),
            ("schema = 1\ntypo = 1", "unknown field"),
            ("schema = 1\ndefault_host = \"x\"", "default_host"),
            ("schema = 1\n[host.\"a b\"]\nssh = \"a\"", "host name"),
            ("schema = 1\n[host.a]\nssh = \"-oProxyCommand=x\"", "ssh"),
            ("schema = 1\n[host.a]\nssh = \"a;b\"", "ssh"),
            ("schema = 1\n[host.a]\nssh = \"a\"\n[host.a.wake]\nmac = \"nope\"", "MAC"),
            ("schema = 1\n[host.a]\nssh = \"a\"\n[host.a.wake]\nbroadcast = \"255.255.255.255\"", "broadcast"),
            ("schema = 1\n[host.a]\nssh = \"a\"\n[server.m]\nkind = \"command\"\nhost = \"b\"\nargv = [\"x\"]", "unknown host"),
            ("schema = 1\n[host.a]\nssh = \"a\"\n[server.m]\nkind = \"command\"\nhost = \"a\"", "argv"),
            ("schema = 1\n[agents]\nenvironment = \"X\"\nwarn_below_percent = 101", "warn_below_percent"),
        ];
        for (text, expected) in cases {
            let error = Config::parse(text).expect_err(text);
            assert!(error.message.contains(expected), "{text}: {}", error.message);
        }
    }
}
