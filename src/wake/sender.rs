//! Sends the packet from this machine, but only onto the configured home network.
use std::net::{Ipv4Addr, SocketAddrV4, UdpSocket};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::packet::magic_packet;
use crate::config::{Cidr, MacAddr, WakeConfig};
use crate::error::{Error, Result};
use crate::platform::{Cmd, Runner};

const PORT: u16 = 9;
const BURST: usize = 3;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LocalAddress {
    pub interface: String,
    pub address: Ipv4Addr,
    pub network: Cidr,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "via", rename_all = "kebab-case")]
pub enum Route {
    Local { interface: String, source: Ipv4Addr, broadcast: Ipv4Addr },
    Relay { ssh: String },
}

impl std::fmt::Display for Route {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Route::Local { interface, broadcast, .. } => write!(f, "{interface} to {broadcast}"),
            Route::Relay { ssh } => write!(f, "relay {ssh}"),
        }
    }
}

impl Serialize for Cidr {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Cidr {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        String::deserialize(deserializer)?.parse().map_err(serde::de::Error::custom)
    }
}

pub fn local_addresses() -> Vec<LocalAddress> {
    if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter(|i| !i.is_loopback())
        .filter_map(|i| match i.addr {
            if_addrs::IfAddr::V4(v4) => Some(LocalAddress {
                interface: i.name,
                address: v4.ip,
                network: Cidr::from_netmask(v4.ip, v4.netmask).ok()?,
            }),
            if_addrs::IfAddr::V6(_) => None,
        })
        .collect()
}

/// Picks a sender without sending. `router` is the MAC of this machine's current default gateway.
pub fn plan(wake: &WakeConfig, addresses: &[LocalAddress], router: Option<MacAddr>) -> Result<(MacAddr, Route)> {
    if wake.method == crate::config::WakeMethod::Off {
        return Err(Error::refused("wake is switched off for this host"));
    }
    let mac = wake.mac.ok_or_else(|| {
        Error::unsupported("no wake target is configured").hint("run `deckctl wake setup` while the Deck is awake")
    })?;
    let home = wake.network.and_then(|network| addresses.iter().find(|a| network == a.network));
    let mut unconfirmed = None;
    if let Some(home) = home {
        match (wake.router_mac, router) {
            (Some(expected), Some(actual)) if expected != actual => {}
            // Many networks share a subnet, so an unknown router is not proof of being at home.
            (Some(_), None) => unconfirmed = Some("the router did not answer"),
            (None, _) => unconfirmed = Some("your home router is not on record, run `deckctl wake setup` at home"),
            (Some(_), Some(_)) => {
                return Ok((
                    mac,
                    Route::Local {
                        interface: home.interface.clone(),
                        source: home.address,
                        broadcast: wake.broadcast.unwrap_or(home.network.broadcast()),
                    },
                ));
            }
        }
    }
    if !wake.relay_ssh.is_empty() {
        return Ok((mac, Route::Relay { ssh: wake.relay_ssh.clone() }));
    }
    if let Some(reason) = unconfirmed {
        return Err(Error::unsupported(format!("cannot confirm that this is your home network: {reason}")));
    }
    Err(Error::unsupported("this Mac is not on the Deck's home network and no wake relay is configured")
        .hint("wake it at home, or keep it awake on AC with `deckctl headless` before you leave"))
}

/// A sent packet proves nothing about the target. Callers must wait for a verified login.
pub fn send(mac: MacAddr, source: Ipv4Addr, broadcast: Ipv4Addr) -> Result<usize> {
    let fail = |e| Error::io(format!("sending the wake packet to {broadcast}"), e);
    let socket = UdpSocket::bind(SocketAddrV4::new(source, 0)).map_err(fail)?;
    socket.set_broadcast(true).map_err(fail)?;
    let packet = magic_packet(mac);
    for i in 0..BURST {
        if i > 0 {
            std::thread::sleep(Duration::from_millis(100));
        }
        socket.send_to(&packet, SocketAddrV4::new(broadcast, PORT)).map_err(fail)?;
    }
    Ok(BURST)
}

/// MAC of the default gateway, as already known to this machine.
pub fn router_mac(runner: &dyn Runner) -> Option<MacAddr> {
    if cfg!(target_os = "macos") {
        let route = runner.check(&Cmd::new("route", ["-n", "get", "default"])).ok()?;
        let gateway = route.lines().find_map(|l| l.trim().strip_prefix("gateway: "))?;
        after(&runner.check(&Cmd::new("arp", ["-n", gateway])).ok()?, "at")
    } else {
        let route = runner.check(&Cmd::new("ip", ["route", "show", "default"])).ok()?;
        let gateway = route.split_whitespace().skip_while(|w| *w != "via").nth(1)?;
        after(&runner.check(&Cmd::new("ip", ["neigh", "show", gateway])).ok()?, "lladdr")
    }
}

fn after(text: &str, word: &str) -> Option<MacAddr> {
    text.split_whitespace().skip_while(|w| *w != word).nth(1)?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::Kind;

    const MAC: &str = "02:00:00:00:00:01";
    const ROUTER: &str = "02:00:00:00:00:fe";

    fn config(relay: &str) -> WakeConfig {
        WakeConfig {
            mac: Some(MAC.parse().unwrap()),
            network: Some("192.168.50.0/24".parse().unwrap()),
            broadcast: Some([192, 168, 50, 255].into()),
            router_mac: Some(ROUTER.parse().unwrap()),
            relay_ssh: relay.into(),
            ..WakeConfig::default()
        }
    }

    fn on(network: &str, address: [u8; 4]) -> Vec<LocalAddress> {
        vec![LocalAddress { interface: "en0".into(), address: address.into(), network: network.parse().unwrap() }]
    }

    #[test]
    fn only_the_home_network_is_used() {
        let home = on("192.168.50.0/24", [192, 168, 50, 5]);
        let router = Some(ROUTER.parse().unwrap());
        let stranger = Some("02:00:00:00:00:aa".parse().unwrap());
        assert!(matches!(plan(&config(""), &home, router), Ok((_, Route::Local { .. }))));
        // Same subnet behind another router, a wider prefix, another network, nothing at all.
        assert_eq!(plan(&config(""), &home, stranger).unwrap_err().kind, Kind::Unsupported);
        assert_eq!(plan(&config(""), &home, None).unwrap_err().kind, Kind::Unsupported);
        for addresses in [on("192.168.0.0/16", [192, 168, 50, 5]), on("10.0.0.0/24", [10, 0, 0, 2]), vec![]] {
            assert_eq!(plan(&config(""), &addresses, router).unwrap_err().kind, Kind::Unsupported);
        }
    }

    #[test]
    fn an_unknown_router_never_counts_as_home() {
        let home = on("192.168.50.0/24", [192, 168, 50, 5]);
        let mut unknown = config("");
        unknown.router_mac = None;
        let stranger = Some("02:00:00:00:00:aa".parse().unwrap());
        assert_eq!(plan(&unknown, &home, stranger).unwrap_err().kind, Kind::Unsupported);
        unknown.relay_ssh = "nas".into();
        assert_eq!(plan(&unknown, &home, stranger).unwrap().1, Route::Relay { ssh: "nas".into() });
    }

    #[test]
    fn away_from_home_a_relay_is_used() {
        let away = on("10.0.0.0/24", [10, 0, 0, 2]);
        assert_eq!(plan(&config("nas"), &away, None).unwrap().1, Route::Relay { ssh: "nas".into() });
    }

    #[test]
    fn an_empty_config_never_sends() {
        let home = on("192.168.50.0/24", [192, 168, 50, 5]);
        assert_eq!(plan(&WakeConfig::default(), &home, None).unwrap_err().kind, Kind::Unsupported);
    }
}
