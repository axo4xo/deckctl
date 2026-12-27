use std::fmt;
use std::net::Ipv4Addr;
use std::str::FromStr;

use crate::error::{Error, Result};

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct MacAddr(pub [u8; 6]);

impl FromStr for MacAddr {
    type Err = Error;

    fn from_str(text: &str) -> Result<Self> {
        let invalid = || Error::config(format!("\"{text}\" is not a MAC address"));
        let separator = if text.contains('-') { '-' } else { ':' };
        let mut bytes = [0u8; 6];
        let mut parts = text.split(separator);
        for byte in &mut bytes {
            let part = parts.next().ok_or_else(invalid)?;
            // macOS `arp` prints single digits, so accept one or two.
            if part.is_empty() || part.len() > 2 || !part.chars().all(|c| c.is_ascii_hexdigit()) {
                return Err(invalid());
            }
            *byte = u8::from_str_radix(part, 16).map_err(|_| invalid())?;
        }
        if parts.next().is_some() {
            return Err(invalid());
        }
        if bytes == [0; 6] || bytes[0] & 1 == 1 {
            return Err(Error::config(format!("MAC {text} is not a unicast device address")));
        }
        Ok(Self(bytes))
    }
}

impl fmt::Display for MacAddr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [a, b, c, d, e, g] = self.0;
        write!(f, "{a:02x}:{b:02x}:{c:02x}:{d:02x}:{e:02x}:{g:02x}")
    }
}

impl fmt::Debug for MacAddr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

/// An IPv4 subnet, stored with host bits cleared.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Cidr {
    base: Ipv4Addr,
    prefix: u8,
}

impl Cidr {
    /// Prefixes above /30 have no usable broadcast address, below /8 is never a home network.
    pub fn new(address: Ipv4Addr, prefix: u8) -> Result<Self> {
        if !(8..=30).contains(&prefix) {
            return Err(Error::config(format!("prefix /{prefix} has no usable subnet broadcast")));
        }
        let base = Ipv4Addr::from(u32::from(address) & mask(prefix));
        Ok(Self { base, prefix })
    }

    pub fn from_netmask(address: Ipv4Addr, netmask: Ipv4Addr) -> Result<Self> {
        let bits = u32::from(netmask);
        if bits.leading_ones() + bits.trailing_zeros() != 32 {
            return Err(Error::config(format!("netmask {netmask} is not contiguous")));
        }
        Self::new(address, bits.leading_ones() as u8)
    }

    pub fn broadcast(&self) -> Ipv4Addr {
        Ipv4Addr::from(u32::from(self.base) | !mask(self.prefix))
    }

    pub fn contains(&self, address: Ipv4Addr) -> bool {
        u32::from(address) & mask(self.prefix) == u32::from(self.base)
    }
}

fn mask(prefix: u8) -> u32 {
    u32::MAX << (32 - prefix)
}

impl FromStr for Cidr {
    type Err = Error;

    fn from_str(text: &str) -> Result<Self> {
        let invalid = || Error::config(format!("\"{text}\" is not an IPv4 subnet like 192.168.1.0/24"));
        let (address, prefix) = text.split_once('/').ok_or_else(invalid)?;
        Self::new(address.parse().map_err(|_| invalid())?, prefix.parse().map_err(|_| invalid())?)
    }
}

impl fmt::Display for Cidr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.base, self.prefix)
    }
}

impl fmt::Debug for Cidr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

/// The sample config uses `""` for "not configured yet".
pub mod empty_is_none {
    use std::fmt::Display;
    use std::str::FromStr;

    use serde::{Deserialize, Deserializer, Serializer, de::Error as _};

    pub fn serialize<T: Display, S: Serializer>(value: &Option<T>, serializer: S) -> Result<S::Ok, S::Error> {
        match value {
            Some(value) => serializer.collect_str(value),
            None => serializer.serialize_str(""),
        }
    }

    pub fn deserialize<'de, T, D>(deserializer: D) -> Result<Option<T>, D::Error>
    where
        T: FromStr<Err: Display>,
        D: Deserializer<'de>,
    {
        let text = String::deserialize(deserializer)?;
        if text.is_empty() {
            return Ok(None);
        }
        text.parse().map(Some).map_err(D::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn broadcast_follows_the_real_prefix() {
        for (cidr, expected) in [
            ("192.168.50.138/24", "192.168.50.255"),
            ("10.1.2.3/22", "10.1.3.255"),
            ("172.16.5.9/28", "172.16.5.15"),
            ("10.0.0.1/8", "10.255.255.255"),
        ] {
            assert_eq!(cidr.parse::<Cidr>().unwrap().broadcast().to_string(), expected);
        }
    }

    #[test]
    fn unusable_subnets_are_rejected() {
        for cidr in ["10.0.0.1/32", "10.0.0.1/31", "10.0.0.1/0", "10.0.0.1", "x/24"] {
            assert!(cidr.parse::<Cidr>().is_err(), "{cidr}");
        }
        assert!(Cidr::from_netmask([10, 0, 0, 1].into(), [255, 0, 255, 0].into()).is_err());
    }

    #[test]
    fn mac_parsing() {
        assert_eq!("2:0:0:a:b:c".parse::<MacAddr>().unwrap().to_string(), "02:00:00:0a:0b:0c");
        assert_eq!("02-00-00-0A-0B-0C".parse::<MacAddr>().unwrap().to_string(), "02:00:00:0a:0b:0c");
        for bad in [
            "",
            "ff:ff:ff:ff:ff:ff",
            "00:00:00:00:00:00",
            "01:00:5e:00:00:01",
            "02:00:00:00:00",
            "02:00:00:00:00:00:00",
            "zz:00:00:00:00:00",
        ] {
            assert!(bad.parse::<MacAddr>().is_err(), "{bad}");
        }
    }
}
