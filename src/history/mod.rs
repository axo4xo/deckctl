//! Local SQLite history of deployments and benchmarks. Optional: nothing else depends on it,
//! and a broken database only costs the history.
use serde::Serialize;

use crate::deploy::Benchmark;
use crate::error::{Error, Result};

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Deployment {
    pub at: i64,
    pub project: String,
    pub release: String,
    pub commit: Option<String>,
    pub host: String,
}

#[cfg(feature = "history")]
pub use sqlite::History;

#[cfg(not(feature = "history"))]
pub struct History;

#[cfg(not(feature = "history"))]
impl History {
    pub fn open(_: &std::path::Path) -> Result<Self> {
        Err(Error::unsupported("this build has no history support"))
    }
    pub fn add_deployment(&self, _: &Deployment) -> Result<()> {
        Ok(())
    }
    pub fn deployments(&self, _: &str) -> Result<Vec<Deployment>> {
        Ok(Vec::new())
    }
    pub fn add_benchmark(&self, _: &str, _: &Benchmark) -> Result<()> {
        Ok(())
    }
    pub fn benchmarks(&self, _: &str) -> Result<Vec<Benchmark>> {
        Ok(Vec::new())
    }
}

#[cfg(feature = "history")]
mod sqlite {
    use std::path::Path;
    use std::time::Duration;

    use rusqlite::{Connection, params};

    use super::*;

    pub struct History(Connection);

    const SCHEMA: &str = "
        CREATE TABLE IF NOT EXISTS deployment (
            at INTEGER NOT NULL, project TEXT NOT NULL, release TEXT NOT NULL, commit_id TEXT, host TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS benchmark (
            job TEXT PRIMARY KEY, project TEXT NOT NULL, at INTEGER NOT NULL, data TEXT NOT NULL);
        PRAGMA user_version = 1;";

    fn failed(error: rusqlite::Error) -> Error {
        Error::command(format!("history database: {error}"))
    }

    impl History {
        pub fn open(path: &Path) -> Result<Self> {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).map_err(|e| Error::io(parent.display(), e))?;
            }
            let db = Connection::open(path).map_err(failed)?;
            db.busy_timeout(Duration::from_secs(3)).map_err(failed)?;
            let version: i64 = db.query_row("PRAGMA user_version", [], |row| row.get(0)).map_err(failed)?;
            if version > 1 {
                return Err(Error::unsupported("the history was written by a newer deckctl"));
            }
            db.execute_batch(SCHEMA).map_err(failed)?;
            Ok(Self(db))
        }

        pub fn add_deployment(&self, d: &Deployment) -> Result<()> {
            let sql = "INSERT INTO deployment VALUES (?1, ?2, ?3, ?4, ?5)";
            self.0.execute(sql, params![d.at, d.project, d.release, d.commit, d.host]).map(drop).map_err(failed)
        }

        /// Newest first.
        pub fn deployments(&self, project: &str) -> Result<Vec<Deployment>> {
            let sql = "SELECT at, project, release, commit_id, host FROM deployment WHERE project = ?1 ORDER BY rowid DESC LIMIT 50";
            let mut query = self.0.prepare(sql).map_err(failed)?;
            let rows = query.query_map([project], |row| {
                Ok(Deployment {
                    at: row.get(0)?,
                    project: row.get(1)?,
                    release: row.get(2)?,
                    commit: row.get(3)?,
                    host: row.get(4)?,
                })
            });
            rows.map_err(failed)?.collect::<rusqlite::Result<_>>().map_err(failed)
        }

        /// The job ID makes a second recording after a reattach harmless.
        pub fn add_benchmark(&self, job: &str, b: &Benchmark) -> Result<()> {
            let sql = "INSERT OR IGNORE INTO benchmark VALUES (?1, ?2, ?3, ?4)";
            let data = serde_json::to_string(b)?;
            self.0.execute(sql, params![job, b.project, b.at, data]).map(drop).map_err(failed)
        }

        /// Newest first. Rows this version cannot read are skipped.
        pub fn benchmarks(&self, project: &str) -> Result<Vec<Benchmark>> {
            let sql = "SELECT data FROM benchmark WHERE project = ?1 ORDER BY at DESC, rowid DESC LIMIT 500";
            let mut query = self.0.prepare(sql).map_err(failed)?;
            let rows = query.query_map([project], |row| row.get::<_, String>(0)).map_err(failed)?;
            Ok(rows.flatten().filter_map(|data| serde_json::from_str(&data).ok()).collect())
        }
    }
}
