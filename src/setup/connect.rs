use std::collections::BTreeMap;
use std::path::Path;

use crate::config::{Config, Editor};
use crate::error::{Error, Result};
use crate::platform::properties;
use crate::transport::Ssh;

const PROBE: &str = include_str!("../../deploy/probe.sh");

pub type Facts = BTreeMap<String, String>;

/// Creates an empty, valid config. Never touches an existing one.
pub fn init(path: &Path, dry_run: bool) -> Result<bool> {
    if path.exists() {
        Config::load(path)?;
        return Ok(false);
    }
    if !dry_run {
        Config::default().save(path)?;
    }
    Ok(true)
}

/// Asks a host about itself over plain SSH, before any helper is installed.
pub fn probe(target: &str) -> Result<Facts> {
    let output = Ssh::new(target)?.script(PROBE, &[])?;
    let facts: Facts =
        properties(&output).into_iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    if facts.contains_key("machine") {
        return Ok(facts);
    }
    Err(Error::protocol(format!("{target} gave an incomplete answer, is it a Linux host with bash?")))
}

/// Selects and validates an SSH target. Refuses to silently repoint a name at another machine.
pub fn connect(
    path: &Path,
    name: &str,
    ssh: Option<&str>,
    gateway: Option<&str>,
    dry_run: bool,
) -> Result<Facts> {
    crate::config::check_name("host", name)?;
    let mut editor = Editor::open(path)?;
    let config = Config::parse(&editor.text())?;
    let known = config.host.get(name);
    let target = ssh.or(known.map(|host| host.ssh.as_str())).ok_or_else(|| {
        Error::usage(format!("which SSH target is {name}?")).hint(format!("deckctl connect {name} --ssh <alias or user@host>"))
    })?;
    let facts = probe(target)?;
    let identity = facts["machine"].as_str();
    if let Some(expected) = known.and_then(|host| host.identity.as_deref())
        && expected != identity
    {
        return Err(Error::refused(format!("{target} is a different machine than the {name} you connected before"))
            .hint(format!("remove identity from [host.{name}] if you replaced the machine")));
    }
    editor.set(&["host", name, "ssh"], target)?;
    editor.set(&["host", name, "identity"], identity)?;
    if let Some(gateway) = gateway {
        editor.set(&["host", name, "gateway"], gateway)?;
    }
    if config.default_host.is_none() {
        editor.set(&["default_host"], name)?;
    }
    Config::parse(&editor.text())?;
    if !dry_run {
        editor.save(path)?;
    }
    Ok(facts)
}
