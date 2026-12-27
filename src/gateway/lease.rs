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

/// What was opened. Keeps the unit, so a route can be closed even after the policy has changed.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Lease {
    unit: String,
    ends: i64,
}

type Leases = BTreeMap<String, Lease>;

pub struct Gateway<'a> {
    /// A broken policy opens nothing, but it must not keep expired routes open either.
    policy: Result<Policy>,
    leases: PathBuf,
    runner: &'a dyn Runner,
    now: i64,
}

impl Policy {
    fn parse(text: &str) -> Result<Self> {
        let policy: Self = toml::from_str(text).map_err(|e| Error::config(format!("gateway policy: {e}")))?;
        for (name, route) in &policy.route {
            crate::config::check_name("route", name)?;
            if !route.unit.ends_with(".service")
                || route.unit.starts_with('-')
                || !(30..=3600).contains(&route.ttl_seconds)
            {
                return Err(Error::config(format!("route {name} needs a .service unit and a ttl of 30 to 3600 s")));
            }
        }
        Ok(policy)
    }
}

impl<'a> Gateway<'a> {
    pub fn open(runner: &'a dyn Runner) -> Self {
        let path = "/etc/deckctl/gateway.toml";
        let policy = std::fs::read_to_string(path).map_err(|e| Error::io(path, e));
        Self {
            policy: policy.and_then(|text| Policy::parse(&text)),
            leases: PathBuf::from("/var/lib/deckctl/leases.json"),
            runner,
            now: store::now(),
        }
    }

    pub fn new(policy: &str, leases: &Path, runner: &'a dyn Runner, now: i64) -> Self {
        Self { policy: Policy::parse(policy), leases: leases.to_path_buf(), runner, now }
    }

    fn route(&self, name: &str) -> Result<&RoutePolicy> {
        let policy = self.policy.as_ref().map_err(Clone::clone)?;
        policy.route.get(name).ok_or_else(|| Error::refused(format!("route \"{name}\" is not allowed on this gateway")))
    }

    fn systemctl(&self, verb: &str, unit: &str) -> Result<()> {
        self.runner.check(&Cmd::new("systemctl", [verb, unit])).map(drop)
    }

    pub fn handle(&self, request: &RouteRequest) -> Result<Reply> {
        let mut leases: Leases = store::read_json(&self.leases)?.unwrap_or_default();
        // Expired routes close first, whatever becomes of the request itself.
        let expired = self.expire(&mut leases);
        store::write_json(&self.leases, &leases)?;
        match request {
            RouteRequest::Renew { route } => {
                let policy = self.route(route)?;
                // Record the lease first, so a crash after the start cannot leave a route without an end.
                leases.insert(route.clone(), Lease { unit: policy.unit.clone(), ends: self.now + policy.ttl_seconds });
                store::write_json(&self.leases, &leases)?;
                self.systemctl("start", &policy.unit)?;
            }
            RouteRequest::Release { route } => {
                let unit = match leases.get(route) {
                    Some(lease) => lease.unit.clone(),
                    None => self.route(route)?.unit.clone(),
                };
                self.systemctl("stop", &unit)?;
                leases.remove(route);
                store::write_json(&self.leases, &leases)?;
            }
            // The timer asks this way, so a broken policy shows up as a failed unit.
            RouteRequest::Status => {
                self.policy.as_ref().map_err(Clone::clone)?;
            }
        }
        expired?;
        Ok(Reply { leases: leases.into_iter().map(|(name, lease)| (name, lease.ends)).collect() })
    }

    /// Closes every route whose lease ran out or that the administrator took off the list. A route
    /// that does not close stays recorded for the next attempt and does not hold up the others.
    fn expire(&self, leases: &mut Leases) -> Result<()> {
        let removed = |name: &str| self.policy.as_ref().is_ok_and(|p| !p.route.contains_key(name));
        let mut result = Ok(());
        leases.retain(|name, lease| {
            if lease.ends > self.now && !removed(name) {
                return true;
            }
            match self.systemctl("stop", &lease.unit) {
                Ok(()) => false,
                Err(error) => {
                    result = Err(error);
                    true
                }
            }
        });
        result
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
        let at = |now| Gateway::new(POLICY, &leases, &runner, now);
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
        let gateway = Gateway::new(POLICY, &dir.path().join("l.json"), &runner, 1);
        for route in ["ssh", "../x", "minecraft;id"] {
            assert_eq!(gateway.handle(&renew(route)).unwrap_err().kind, Kind::Refused);
        }
        assert!(runner.calls().is_empty());
        assert!(Policy::parse("[route.a]\nunit = \"--force\"").is_err());
    }

    #[test]
    fn a_changed_or_broken_policy_still_closes_what_is_open() {
        // Taken off the list while open: closed at once. Broken policy: closed when the lease ends.
        for (policy, now) in [("[route]\n", 1010), ("not toml", 1060)] {
            let dir = tempfile::tempdir().unwrap();
            let leases = dir.path().join("l.json");
            let runner = FakeRunner::default().on("systemctl", "");
            Gateway::new(POLICY, &leases, &runner, 1000).handle(&renew("minecraft")).unwrap();
            let _ = Gateway::new(policy, &leases, &runner, now).handle(&RouteRequest::Status);
            assert!(runner.called("systemctl stop deck-tunnel@25566.service"), "{policy}");
            let after = Gateway::new(POLICY, &leases, &runner, now).handle(&RouteRequest::Status).unwrap();
            assert!(after.leases.is_empty(), "{policy}");
        }
    }

    #[test]
    fn one_stuck_route_does_not_keep_the_others_open() {
        let dir = tempfile::tempdir().unwrap();
        let leases = dir.path().join("l.json");
        let policy = "[route.a]\nunit = \"a.service\"\n[route.b]\nunit = \"b.service\"\n";
        let runner = FakeRunner::default().on("systemctl", "").fail("systemctl stop a.service", 5, "stuck");
        for route in ["a", "b"] {
            Gateway::new(policy, &leases, &runner, 1000).handle(&renew(route)).unwrap();
        }
        let late = Gateway::new(policy, &leases, &runner, 2000);
        assert!(late.handle(&RouteRequest::Status).is_err(), "the timer unit must show the problem");
        assert!(runner.called("systemctl stop b.service"));
        assert!(late.handle(&RouteRequest::Status).is_err(), "and it tries again");
    }
}
