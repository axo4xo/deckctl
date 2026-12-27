//! Targeted edits that keep the user's comments and unrelated settings.
use std::path::Path;

use toml_edit::{DocumentMut, Item, Table};

use super::Config;
use crate::error::{Error, Result};
use crate::store;

pub struct Editor {
    document: DocumentMut,
}

impl Editor {
    pub fn open(path: &Path) -> Result<Self> {
        match std::fs::read_to_string(path) {
            Ok(text) => Self::parse(&text),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Self::parse(&format!("schema = {}\n", super::SCHEMA)),
            Err(e) => Err(Error::io(path.display(), e)),
        }
    }

    pub fn parse(text: &str) -> Result<Self> {
        let document = text.parse().map_err(|e| Error::config(format!("invalid config: {e}")))?;
        Ok(Self { document })
    }

    pub fn set(&mut self, path: &[&str], value: impl Into<toml_edit::Value>) -> Result<()> {
        let (key, sections) = path.split_last().ok_or_else(|| Error::usage("empty config path"))?;
        let mut table = self.document.as_table_mut();
        for section in sections {
            table = table
                .entry(section)
                .or_insert_with(|| {
                    let mut table = Table::new();
                    table.set_implicit(true);
                    Item::Table(table)
                })
                .as_table_mut()
                .ok_or_else(|| Error::config(format!("{section} is not a table")))?;
        }
        assign(table, key, toml_edit::value(value));
        Ok(())
    }

    /// Copies `other` over this document. Sections that only exist here stay, but a setting that
    /// `other` dropped from a shared section goes, so a removed gateway cannot live on.
    pub fn merge(&mut self, other: &str) -> Result<()> {
        let other = Self::parse(other)?;
        merge(self.document.as_table_mut(), other.document.as_table());
        Ok(())
    }

    pub fn text(&self) -> String {
        self.document.to_string()
    }

    /// Validates the result as a whole before replacing the file.
    pub fn save(&self, path: &Path) -> Result<Config> {
        let text = self.text();
        let config = Config::parse(&text)?;
        store::write_atomic(path, text.as_bytes())?;
        Ok(config)
    }
}

fn merge(target: &mut Table, source: &Table) {
    target.retain(|key, item| item.is_table() || source.contains_key(key));
    for (key, item) in source {
        match (target.get_mut(key).and_then(Item::as_table_mut), item.as_table()) {
            (Some(target), Some(source)) => merge(target, source),
            _ => assign(target, key, item.clone()),
        }
    }
}

/// Replaces a value but keeps the comment behind it.
fn assign(table: &mut Table, key: &str, mut item: Item) {
    let old = table.get(key).and_then(Item::as_value).map(|value| value.decor().clone());
    if let (Some(decor), Some(value)) = (old, item.as_value_mut()) {
        *value.decor_mut() = decor;
    }
    table.insert(key, item);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_keep_comments_and_unrelated_settings() {
        let mut editor =
            Editor::parse("schema = 1 # mine\n[host.a]\nssh = \"x\"\n[agents]\nenvironment = \"E\"\n").unwrap();
        editor.set(&["host", "a", "wake", "mac"], "02:00:00:00:00:01").unwrap();
        editor.set(&["host", "a", "gateway"], "gw").unwrap();
        editor.merge("schema = 1\n[host.a]\nssh = \"y\"\n").unwrap();
        let text = editor.text();
        let config = Config::parse(&text).unwrap();
        assert!(text.contains("# mine"));
        assert_eq!(config.host["a"].ssh, "y");
        assert_eq!(config.host["a"].gateway, None, "a setting removed at the source goes");
        assert_eq!(config.host["a"].wake.mac.unwrap().to_string(), "02:00:00:00:00:01");
        assert_eq!(config.agents.unwrap().environment, "E");
    }
}
