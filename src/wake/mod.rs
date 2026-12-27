//! Waking the Deck from another machine and proving that it is really awake.
pub mod inspect;
mod packet;
mod sender;

use std::time::Duration;

use serde::{Deserialize, Serialize};

pub use inspect::{WakePath, inspect};
pub use packet::magic_packet;
pub use sender::{LocalAddress, Route, local_addresses, plan, router_mac, send};

use crate::error::{Error, Kind, Result};
use crate::protocol::Hello;
use crate::telemetry::SessionKind;

const RESEND: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_secs(1);
const SESSION_GRACE: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Outcome {
    AlreadyAwake,
    Woken,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Report {
    pub outcome: Outcome,
    pub route: Option<Route>,
    pub packets_sent: usize,
    pub ssh_ready_seconds: Option<f64>,
    pub session: SessionKind,
    pub session_ready_seconds: Option<f64>,
}

/// The outside world as the wake flow sees it. Tests replace all of it, including the clock.
pub trait World {
    /// A fresh SSH login that asks the helper who it is.
    fn hello(&self) -> Result<Hello>;
    fn session(&self) -> Result<SessionKind>;
    fn route(&self) -> Result<Route>;
    fn send(&self, route: &Route) -> Result<usize>;
    fn elapsed(&self) -> Duration;
    fn pause(&self, duration: Duration);
}

/// Probes first and only sends a packet when nothing at all answers.
pub fn ensure_awake(
    world: &dyn World,
    identity: Option<&str>,
    timeout: Duration,
    progress: &mut dyn FnMut(&str),
) -> Result<Report> {
    match world.hello() {
        Ok(hello) => {
            verify(&hello, identity)?;
            return Ok(Report {
                outcome: Outcome::AlreadyAwake,
                route: None,
                packets_sent: 0,
                ssh_ready_seconds: None,
                session: world.session().unwrap_or(SessionKind::Unknown),
                session_ready_seconds: None,
            });
        }
        // Login, host key and helper problems all mean the machine is awake.
        Err(error) if error.kind != Kind::Unreachable => return Err(error),
        Err(_) => {}
    }
    let route = world.route()?;
    progress(&format!("no answer, sending a wake request over {route}"));
    let started = world.elapsed();
    let since = |world: &dyn World| world.elapsed() - started;
    let mut packets = world.send(&route)?;
    let mut last_sent = world.elapsed();
    let hello = loop {
        world.pause(POLL);
        match world.hello() {
            Ok(hello) => break hello,
            Err(error) if error.kind != Kind::Unreachable => return Err(error),
            Err(_) => {}
        }
        if since(world) >= timeout {
            return Err(Error::timeout(format!(
                "the Deck did not answer within {} s after {packets} wake packets",
                timeout.as_secs()
            ))
            .hint("it may be shut down, off this network or without wake support, see `deckctl wake doctor`"));
        }
        if world.elapsed() - last_sent >= RESEND {
            packets += world.send(&route)?;
            last_sent = world.elapsed();
        }
    };
    verify(&hello, identity)?;
    let ssh_ready = since(world);
    progress(&format!("verified {} after {:.1} s", hello.identity.hostname, ssh_ready.as_secs_f64()));
    let mut session = world.session().unwrap_or(SessionKind::Unknown);
    while !matches!(session, SessionKind::Gamescope | SessionKind::Plasma) && since(world) - ssh_ready < SESSION_GRACE {
        world.pause(POLL);
        session = world.session().unwrap_or(SessionKind::Unknown);
    }
    let ready = matches!(session, SessionKind::Gamescope | SessionKind::Plasma);
    Ok(Report {
        outcome: Outcome::Woken,
        route: Some(route),
        packets_sent: packets,
        ssh_ready_seconds: Some(ssh_ready.as_secs_f64()),
        session,
        session_ready_seconds: ready.then(|| since(world).as_secs_f64()),
    })
}

fn verify(hello: &Hello, identity: Option<&str>) -> Result<()> {
    match identity {
        Some(expected) if expected != hello.identity.machine => {
            Err(Error::refused(format!("{} answered, but it is not the connected machine", hello.identity.hostname)))
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};

    use super::*;
    use crate::telemetry::Identity;

    struct Fake {
        answers: RefCell<Vec<Result<()>>>,
        machine: &'static str,
        sent: Cell<usize>,
        clock: Cell<Duration>,
        wakes_after: Option<Duration>,
    }

    impl Fake {
        fn new(first: Result<()>, wakes_after: Option<u64>) -> Self {
            Self {
                answers: RefCell::new(vec![first]),
                machine: "deck",
                sent: Cell::new(0),
                clock: Cell::default(),
                wakes_after: wakes_after.map(Duration::from_secs),
            }
        }
    }

    impl World for Fake {
        fn hello(&self) -> Result<Hello> {
            if let Some(answer) = self.answers.borrow_mut().pop() {
                answer?;
            } else if self.wakes_after.is_none_or(|at| self.clock.get() < at) {
                return Err(Error::unreachable("asleep"));
            }
            Ok(Hello {
                version: "x".into(),
                commit: "x".into(),
                protocol: 1,
                identity: Identity {
                    hostname: "deck".into(),
                    product: "x".into(),
                    os: "steamos".into(),
                    os_version: "3".into(),
                    kernel: "6".into(),
                    arch: "x86_64".into(),
                    machine: self.machine.into(),
                    uptime_seconds: 1,
                },
            })
        }
        fn session(&self) -> Result<SessionKind> {
            Ok(SessionKind::Gamescope)
        }
        fn route(&self) -> Result<Route> {
            Ok(Route::Relay { ssh: "nas".into() })
        }
        fn send(&self, _: &Route) -> Result<usize> {
            self.sent.set(self.sent.get() + 1);
            Ok(3)
        }
        fn elapsed(&self) -> Duration {
            self.clock.get()
        }
        fn pause(&self, duration: Duration) {
            self.clock.set(self.clock.get() + duration);
        }
    }

    fn wake(world: &Fake) -> Result<Report> {
        ensure_awake(world, Some("deck"), Duration::from_secs(60), &mut |_| {})
    }

    #[test]
    fn an_awake_deck_is_left_alone() {
        let world = Fake::new(Ok(()), None);
        assert_eq!(wake(&world).unwrap().outcome, Outcome::AlreadyAwake);
        assert_eq!(world.sent.get(), 0);
    }

    #[test]
    fn only_an_unreachable_host_gets_a_packet() {
        for kind in [Kind::HostKey, Kind::Auth, Kind::Command, Kind::Protocol, Kind::Timeout] {
            let world = Fake::new(Err(Error::new(kind, "x")), Some(1));
            assert_eq!(wake(&world).unwrap_err().kind, kind);
            assert_eq!(world.sent.get(), 0, "{kind:?}");
        }
    }

    #[test]
    fn success_needs_a_verified_login() {
        let world = Fake::new(Err(Error::unreachable("x")), Some(12));
        let report = wake(&world).unwrap();
        assert_eq!((report.outcome, world.sent.get()), (Outcome::Woken, 2));
        assert_eq!(report.ssh_ready_seconds, Some(12.0));

        let mut stranger = Fake::new(Err(Error::unreachable("x")), Some(3));
        stranger.machine = "other";
        assert_eq!(wake(&stranger).unwrap_err().kind, Kind::Refused);
    }

    #[test]
    fn retries_are_bounded() {
        let world = Fake::new(Err(Error::unreachable("x")), None);
        assert_eq!(wake(&world).unwrap_err().kind, Kind::Timeout);
        assert!(world.sent.get() <= 7, "{}", world.sent.get());
    }
}
