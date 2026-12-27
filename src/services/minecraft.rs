//! The two small protocols a server needs: status ping and RCON.
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::Path;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::platform::properties;

const MAX_PACKET: usize = 1 << 20;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Players {
    pub online: u32,
    pub max: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Ping {
    pub version: String,
    pub players: Players,
    /// Round trip of the protocol's own ping, not of the connection setup.
    pub latency_ms: f64,
}

fn connect(host: &str, port: u16, timeout: Duration) -> Result<TcpStream> {
    let fail = |e| Error::io(format!("{host}:{port}"), e);
    let address = (host, port)
        .to_socket_addrs()
        .map_err(fail)?
        .next()
        .ok_or_else(|| Error::unreachable(format!("{host} has no address")))?;
    let stream = TcpStream::connect_timeout(&address, timeout).map_err(fail)?;
    stream.set_read_timeout(Some(timeout)).map_err(fail)?;
    stream.set_write_timeout(Some(timeout)).map_err(fail)?;
    stream.set_nodelay(true).map_err(fail)?;
    Ok(stream)
}

/// A real status request. Works from the Deck, the Mac or the VPS.
pub fn ping(host: &str, port: u16, timeout: Duration) -> Result<Ping> {
    let mut stream = connect(host, port, timeout)?;
    ping_on(&mut stream, host, port)
        .map_err(|e| Error::io(format!("{host}:{port} is not answering as a Minecraft server"), e))
}

fn ping_on(stream: &mut (impl Read + Write), host: &str, port: u16) -> std::io::Result<Ping> {
    let mut handshake = vec![0];
    put_varint(&mut handshake, u32::MAX); // protocol -1: only asking for the status
    put_varint(&mut handshake, host.len() as u32);
    handshake.extend(host.as_bytes());
    handshake.extend(port.to_be_bytes());
    put_varint(&mut handshake, 1);
    send(stream, &handshake)?;
    send(stream, &[0])?;
    let body = receive(stream)?;
    let mut rest = body.as_slice();
    if get_varint(&mut rest)? != 0 {
        return Err(invalid("unexpected status packet"));
    }
    let length = get_varint(&mut rest)? as usize;
    let text = rest.get(..length).ok_or_else(|| invalid("short status"))?;
    let status: serde_json::Value = serde_json::from_slice(text)?;
    let count = |key: &str| status["players"][key].as_u64().and_then(|v| u32::try_from(v).ok());
    let players = count("online").zip(count("max")).map(|(online, max)| Players { online, max });

    let mut request = vec![1];
    request.extend(7u64.to_be_bytes());
    let started = Instant::now();
    send(stream, &request)?;
    receive(stream)?;
    Ok(Ping {
        version: status["version"]["name"].as_str().unwrap_or("unknown version").to_string(),
        players: players.ok_or_else(|| invalid("no player counts"))?,
        latency_ms: (started.elapsed().as_secs_f64() * 1e4).round() / 10.0,
    })
}

fn invalid(message: &str) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, message)
}

fn send(stream: &mut impl Write, body: &[u8]) -> std::io::Result<()> {
    let mut packet = Vec::with_capacity(body.len() + 5);
    put_varint(&mut packet, body.len() as u32);
    packet.extend(body);
    stream.write_all(&packet)
}

fn receive(stream: &mut impl Read) -> std::io::Result<Vec<u8>> {
    let length = get_varint(stream)? as usize;
    if length > MAX_PACKET {
        return Err(invalid("packet is too large"));
    }
    let mut body = vec![0; length];
    stream.read_exact(&mut body)?;
    Ok(body)
}

fn put_varint(out: &mut Vec<u8>, mut value: u32) {
    while value >= 0x80 {
        out.push(value as u8 | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

fn get_varint(stream: &mut impl Read) -> std::io::Result<u32> {
    let mut value = 0;
    for shift in (0..35).step_by(7) {
        let mut byte = [0];
        stream.read_exact(&mut byte)?;
        value |= u32::from(byte[0] & 0x7f).checked_shl(shift).unwrap_or(0);
        if byte[0] & 0x80 == 0 {
            return Ok(value);
        }
    }
    Err(invalid("varint is too long"))
}

/// Local administration channel. The password stays in server.properties and out of every message.
pub struct Rcon {
    stream: TcpStream,
}

impl Rcon {
    pub fn open(directory: &Path) -> Result<Self> {
        let file = directory.join("server.properties");
        let text = std::fs::read_to_string(&file).map_err(|e| Error::io(file.display(), e))?;
        let settings = properties(&text);
        if settings.get("enable-rcon") != Some(&"true") {
            return Err(Error::unsupported("the server has RCON switched off"));
        }
        let port = settings.get("rcon.port").and_then(|p| p.parse().ok()).unwrap_or(25575);
        let password = settings.get("rcon.password").copied().unwrap_or_default();
        let mut rcon = Self { stream: connect("127.0.0.1", port, Duration::from_secs(60))? };
        let (id, _) = rcon.request(3, password)?;
        if id == -1 {
            return Err(Error::command("the server refused the RCON password"));
        }
        Ok(rcon)
    }

    pub fn command(&mut self, command: &str) -> Result<String> {
        if command.contains(['\n', '\r', '\0']) {
            return Err(Error::usage("a server command must be one line"));
        }
        self.request(2, command).map(|(_, text)| text)
    }

    fn request(&mut self, kind: i32, text: &str) -> Result<(i32, String)> {
        let exchange = |stream: &mut TcpStream| -> std::io::Result<(i32, String)> {
            let mut packet = Vec::new();
            packet.extend((text.len() as i32 + 10).to_le_bytes());
            packet.extend(1i32.to_le_bytes());
            packet.extend(kind.to_le_bytes());
            packet.extend(text.as_bytes());
            packet.extend([0, 0]);
            stream.write_all(&packet)?;
            let mut length = [0; 4];
            stream.read_exact(&mut length)?;
            let length = usize::try_from(i32::from_le_bytes(length)).unwrap_or(0);
            if !(10..=MAX_PACKET).contains(&length) {
                return Err(invalid("bad RCON length"));
            }
            let mut body = vec![0; length];
            stream.read_exact(&mut body)?;
            let id = i32::from_le_bytes([body[0], body[1], body[2], body[3]]);
            Ok((id, String::from_utf8_lossy(&body[8..length - 2]).into_owned()))
        };
        exchange(&mut self.stream).map_err(|e| Error::io("RCON", e))
    }
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;

    use proptest::prelude::*;

    use super::*;

    #[test]
    fn status_ping_against_a_real_socket() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            assert_eq!(receive(&mut stream).unwrap()[0], 0);
            assert_eq!(receive(&mut stream).unwrap(), [0]);
            let json = br#"{"version":{"name":"26.3"},"players":{"max":12,"online":3}}"#;
            let mut body = vec![0];
            put_varint(&mut body, json.len() as u32);
            body.extend(json);
            send(&mut stream, &body).unwrap();
            let ping = receive(&mut stream).unwrap();
            send(&mut stream, &ping).unwrap();
        });
        let ping = ping("127.0.0.1", port, Duration::from_secs(5)).unwrap();
        assert_eq!((ping.version.as_str(), ping.players.online, ping.players.max), ("26.3", 3, 12));
    }

    #[test]
    fn a_web_server_is_not_a_minecraft_server() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let _ = stream.write_all(b"HTTP/1.1 400 Bad Request\r\n\r\n");
        });
        assert!(ping("127.0.0.1", port, Duration::from_secs(2)).is_err());
    }

    proptest! {
        #[test]
        fn varints_round_trip(value: u32) {
            let mut bytes = Vec::new();
            put_varint(&mut bytes, value);
            prop_assert_eq!(get_varint(&mut bytes.as_slice()).unwrap(), value);
        }
    }
}
