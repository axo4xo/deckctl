//! Runs on the gateway. Can only start and stop the units its administrator listed.
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::platform::{Cmd, Runner};
use crate::store;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "kebab-case")]
pub enum RouteRequest {
    Renew { route: String },
    Release { route: String },
    Status,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Reply {
    /// Open routes and when their lease ends.
    pub leases: BTreeMap<String, i64>,
}

/// `/etc/deckctl/gateway.toml`, owned by the administrator of the gateway.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    pub route: BTreeMap<String, RoutePolicy>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoutePolicy {
    /// The systemd unit that forwards exactly this route.
    pub unit: String,
    #[serde(default = "default_ttl")]
    pub ttl_seconds: i64,
}

fn default_ttl() -> i64 {
    120
}

pub struct Gateway<'a> {
    policy: Policy,
    leases: PathBuf,
    runner: &'a dyn Runner,
    now: i64,
}

impl<'a> Gateway<'a> {
    pub fn open(runner: &'a dyn Runner) -> Result<Self> {
        let path = "/etc/deckctl/gateway.toml";
        let text = std::fs::read_to_string(path).map_err(|e| Error::io(path, e))?;
        Self::new(&text, Path::new("/var/lib/deckctl/leases.json"), runner, store::now())
    }

    pub fn new(policy: &str, leases: &Path, runner: &'a dyn Runner, now: i64) -> Result<Self> {
        let policy: Policy = toml::from_str(policy).map_err(|e| Error::config(format!("gateway policy: {e}")))?;
        for (name, route) in &policy.route {
            crate::config::check_name("route", name)?;
            if !route.unit.ends_with(".service")
                || route.unit.starts_with('-')
                || !(30..=3600).contains(&route.ttl_seconds)
            {
                return Err(Error::config(format!("route {name} needs a .service unit and a ttl of 30 to 3600 s")));
            }
        }
        Ok(Self { policy, leases: leases.to_path_buf(), runner, now })
    }

    fn unit(&self, route: &str) -> Result<&RoutePolicy> {
        self.policy
            .route
            .get(route)
            .ok_or_else(|| Error::refused(format!("route \"{route}\" is not allowed on this gateway")))
    }

    fn systemctl(&self, verb: &str, unit: &str) -> Result<()> {
        self.runner.check(&Cmd::new("systemctl", [verb, unit])).map(drop)
    }

    pub fn handle(&self, request: &RouteRequest) -> Result<Reply> {
        let mut leases: BTreeMap<String, i64> = store::read_json(&self.leases)?.unwrap_or_default();
        match request {
            RouteRequest::Renew { route } => {
                let policy = self.unit(route)?;
                // Record the lease first, so a crash after the start cannot leave a route without an end.
                leases.insert(route.clone(), self.now + policy.ttl_seconds);
                store::write_json(&self.leases, &leases)?;
                self.systemctl("start", &policy.unit)?;
            }
            RouteRequest::Release { route } => {
                self.systemctl("stop", &self.unit(route)?.unit)?;
                leases.remove(route);
            }
            RouteRequest::Status => {}
        }
        self.expire(&mut leases)?;
        store::write_json(&self.leases, &leases)?;
        Ok(Reply { leases })
    }

    /// Closes every route whose lease ran out. A timer calls this through `Status`.
    fn expire(&self, leases: &mut BTreeMap<String, i64>) -> Result<()> {
        let expired: Vec<String> = leases.iter().filter(|(_, end)| **end <= self.now).map(|(r, _)| r.clone()).collect();
        for route in expired {
            if let Some(policy) = self.policy.route.get(&route) {
                self.systemctl("stop", &policy.unit)?;
            }
            leases.remove(&route);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::Kind;
    use crate::platform::FakeRunner;

    const POLICY: &str = "[route.minecraft]\nunit = \"deck-tunnel@25566.service\"\nttl_seconds = 60\n";

    fn renew(route: &str) -> RouteRequest {
        RouteRequest::Renew { route: route.into() }
    }

    #[test]
    fn a_route_closes_when_the_deck_stops_renewing() {
        let dir = tempfile::tempdir().unwrap();
        let leases = dir.path().join("leases.json");
        let runner = FakeRunner::default().on("systemctl", "");
        let at = |now| Gateway::new(POLICY, &leases, &runner, now).unwrap();
        assert_eq!(at(1000).handle(&renew("minecraft")).unwrap().leases["minecraft"], 1060);
        assert_eq!(at(1050).handle(&renew("minecraft")).unwrap().leases["minecraft"], 1110);
        assert!(!runner.called("stop"));
        assert!(at(1110).handle(&RouteRequest::Status).unwrap().leases.is_empty());
        assert_eq!(runner.calls().last().unwrap(), "systemctl stop deck-tunnel@25566.service");
    }

    #[test]
    fn only_listed_routes_exist() {
        let dir = tempfile::tempdir().unwrap();
        let runner = FakeRunner::default().on("systemctl", "");
        let gateway = Gateway::new(POLICY, &dir.path().join("l.json"), &runner, 1).unwrap();
        for route in ["ssh", "../x", "minecraft;id"] {
            assert_eq!(gateway.handle(&renew(route)).unwrap_err().kind, Kind::Refused);
        }
        assert!(runner.calls().is_empty());
        assert!(Gateway::new("[route.a]\nunit = \"--force\"", dir.path(), &runner, 1).is_err());
    }
}
