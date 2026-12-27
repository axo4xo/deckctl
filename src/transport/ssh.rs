use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::Stdio;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde_json::Value;

use super::{OnEvent, Transport};
use crate::config::{HostConfig, check_ssh_target, is_safe_remote_path};
use crate::error::{Error, Kind, Result};
use crate::paths;
use crate::platform::{Cmd, Output, RealRunner, Runner};
use crate::protocol::{Envelope, Frame};

/// The system OpenSSH client with strict host keys and no prompts.
#[derive(Debug, Clone)]
pub struct Ssh {
    pub target: String,
    options: Vec<String>,
}

impl Ssh {
    /// Reuses one connection for a minute, which turns repeated round trips into milliseconds.
    pub fn new(target: &str) -> Result<Self> {
        let mut ssh = Self::fresh(target)?;
        let sockets = paths::state_dir()?.join("ssh");
        std::fs::create_dir_all(&sockets).map_err(|e| Error::io(sockets.display(), e))?;
        ssh.option("ControlMaster=auto");
        ssh.option(&format!("ControlPath={}/%C", sockets.display()));
        ssh.option("ControlPersist=60");
        Ok(ssh)
    }

    /// A new connection every time. Wake probes need this, a shared one may be stale after sleep.
    pub fn fresh(target: &str) -> Result<Self> {
        check_ssh_target("ssh target", target)?;
        let mut ssh = Self { target: target.to_string(), options: Vec::new() };
        // macOS waits 5 s for an IPv6 answer that mDNS names rarely have.
        if target.ends_with(".local") {
            ssh.option("AddressFamily=inet");
        }
        for option in [
            "BatchMode=yes",
            "StrictHostKeyChecking=yes",
            "ConnectTimeout=6",
            "ServerAliveInterval=5",
            "ServerAliveCountMax=3",
        ] {
            ssh.option(option);
        }
        Ok(ssh)
    }

    /// Uses exactly one key, for hosts that only accept a restricted command from it.
    pub fn with_identity(target: &str, key: &Path) -> Result<Self> {
        let mut ssh = Self::fresh(target)?;
        ssh.option("IdentitiesOnly=yes");
        ssh.option(&format!("IdentityFile={}", key.display()));
        Ok(ssh)
    }

    fn option(&mut self, value: &str) {
        self.options.extend(["-o".to_string(), value.to_string()]);
    }

    pub fn options(&self) -> &[String] {
        &self.options
    }

    /// `remote` must be made of fixed or validated words, because a remote shell parses it.
    pub fn cmd(&self, remote: &[&str]) -> Result<Cmd> {
        if let Some(word) = remote.iter().find(|word| !is_plain_word(word)) {
            return Err(Error::usage(format!("refusing to send \"{word}\" to a remote shell")));
        }
        let mut args = self.options.clone();
        args.extend(["-T".to_string(), "--".to_string(), self.target.clone()]);
        args.extend(remote.iter().map(|word| word.to_string()));
        Ok(Cmd::new("ssh", args).timeout(30))
    }

    pub fn run(&self, cmd: &Cmd) -> Result<Output> {
        let output = RealRunner.run(cmd)?;
        if output.code == Some(255) {
            return Err(classify(&self.target, &output.stderr));
        }
        Ok(output)
    }

    /// Shows a Unix socket of the host as `local`, for as long as the shared connection lives.
    pub fn forward(&self, local: &Path, remote: &str) -> Result<()> {
        if !is_safe_remote_path(remote) {
            return Err(Error::protocol(format!("\"{remote}\" is not a socket path")));
        }
        let mut args = self.options.clone();
        args.extend(["-O", "forward", "-L"].map(String::from));
        args.extend([format!("{}:{remote}", local.display()), "--".into(), self.target.clone()]);
        let output = self.run(&Cmd::new("ssh", args).timeout(20))?;
        if output.ok() {
            return Ok(());
        }
        Err(Error::command(format!("cannot forward {remote}: {}", last_line(&output.stderr))))
    }

    /// Runs a script that ships with this binary. Arguments are validated words.
    pub fn script(&self, script: &str, args: &[&str]) -> Result<String> {
        let words: Vec<&str> = ["bash", "-s", "--"].into_iter().chain(args.iter().copied()).collect();
        let output = self.run(&self.cmd(&words)?.stdin(script).timeout(60))?;
        if output.ok() {
            return Ok(output.stdout);
        }
        Err(Error::command(format!("{}: {}", self.target, last_line(&output.stderr))))
    }
}

fn is_plain_word(word: &str) -> bool {
    !word.is_empty() && word.chars().all(|c| c.is_ascii_alphanumeric() || "/._-+".contains(c))
}

fn last_line(text: &str) -> &str {
    text.lines().rev().find(|line| !line.trim().is_empty()).unwrap_or("no error output").trim()
}

/// Turns OpenSSH's stderr into a typed error. Only `Unreachable` may ever lead to a wake attempt.
pub fn classify(target: &str, stderr: &str) -> Error {
    let has = |needles: &[&str]| needles.iter().any(|needle| stderr.contains(needle));
    let detail = last_line(stderr);
    if has(&["REMOTE HOST IDENTIFICATION HAS CHANGED"]) {
        return Error::new(Kind::HostKey, format!("the host key of {target} has changed"))
            .hint("verify the new fingerprint on the machine itself before you touch known_hosts");
    }
    if has(&["Host key verification failed", "host key is known for"]) {
        return Error::new(Kind::HostKey, format!("{target} is not a trusted host yet"))
            .hint(format!("connect once with `ssh {target}` and compare the fingerprint"));
    }
    if has(&["Permission denied", "Too many authentication failures", "No more authentication methods"]) {
        return Error::new(Kind::Auth, format!("{target} refused the SSH login"))
            .hint("deckctl needs key authentication for this host");
    }
    // Something answered, so the machine is awake and a wake packet would be wrong.
    if has(&["Connection refused"]) {
        return Error::command(format!("{target} is awake but nothing listens for SSH"));
    }
    if has(&[
        "timed out",
        "No route to host",
        "Host is down",
        "Could not resolve hostname",
        "Network is unreachable",
        "Network is down",
        "not responding",
        "Operation timed out",
        "Connection closed by UNKNOWN",
    ]) {
        return Error::unreachable(format!("{target} is not reachable: {detail}"));
    }
    Error::command(format!("ssh to {target} failed: {detail}"))
}

pub struct SshTransport {
    name: String,
    ssh: Ssh,
    binary: String,
}

impl SshTransport {
    pub fn new(name: &str, host: &HostConfig) -> Result<Self> {
        let binary = host.binary.clone().ok_or_else(|| {
            Error::config(format!("deckctl is not installed on {name} yet")).hint("run `deckctl bootstrap`")
        })?;
        if !is_safe_remote_path(&binary) {
            return Err(Error::config("host binary must be a plain absolute path"));
        }
        Ok(Self { name: name.into(), ssh: Ssh::new(&host.ssh)?, binary })
    }

    /// Skips the shared connection, which may not have noticed a suspend yet.
    pub fn fresh(name: &str, host: &HostConfig) -> Result<Self> {
        let transport = Self::new(name, host)?;
        Ok(Self { ssh: Ssh::fresh(&host.ssh)?, ..transport })
    }

    pub fn drop_shared_connection(host: &HostConfig) -> Result<()> {
        let ssh = Ssh::new(&host.ssh)?;
        let args = ssh.options.iter().cloned().chain(["-O", "exit", &host.ssh].map(String::from));
        RealRunner.run(&Cmd::new("ssh", args)).map(drop)
    }
}

impl Transport for SshTransport {
    fn call(&self, envelope: &Envelope, timeout: Duration, on_event: OnEvent) -> Result<Value> {
        let cmd = self.ssh.cmd(&[&self.binary, "internal", "rpc"])?;
        let mut child = cmd
            .command()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| Error::io("ssh", e))?;
        // Stays open until the answer is in: its end tells the helper that this client is gone.
        let mut stdin = child.stdin.take();
        if let Some(pipe) = stdin.as_mut() {
            let mut line = serde_json::to_vec(envelope)?;
            line.push(b'\n');
            // A failed write shows up as a missing answer below, with ssh's own error text.
            let _ = pipe.write_all(&line);
        }
        let (send, receive) = mpsc::channel();
        if let Some(stdout) = child.stdout.take() {
            std::thread::spawn(move || {
                for line in BufReader::new(stdout).lines().map_while(std::result::Result::ok) {
                    if send.send(line).is_err() {
                        break;
                    }
                }
            });
        }
        let stderr = child.stderr.take().map(|mut pipe| {
            std::thread::spawn(move || {
                let mut text = String::new();
                let _ = pipe.read_to_string(&mut text);
                text
            })
        });
        let deadline = Instant::now() + timeout;
        let answer = loop {
            match receive.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                // Login banners and shell noise are not frames.
                Ok(line) if !line.starts_with('{') => {}
                Ok(line) => match serde_json::from_str(&line) {
                    Ok(Frame::Event { event }) => on_event(event),
                    Ok(Frame::Done { data }) => break Some(Ok(data)),
                    Ok(Frame::Failed { error }) => break Some(Err(error)),
                    Err(e) => break Some(Err(e.into())),
                },
                Err(mpsc::RecvTimeoutError::Disconnected) => break None,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(Error::timeout(format!("{} did not answer within {} s", self.name, timeout.as_secs())));
                }
            }
        };
        drop(stdin);
        let status = child.wait().map_err(|e| Error::io("ssh", e))?;
        if let Some(answer) = answer {
            return answer;
        }
        let stderr = stderr.and_then(|t| t.join().ok()).unwrap_or_default();
        Err(match status.code() {
            Some(255) => classify(&self.name, &stderr),
            Some(126 | 127) => Error::not_found(format!("deckctl is missing at {} on {}", self.binary, self.name))
                .hint("run `deckctl bootstrap`"),
            _ => Error::protocol(format!("{} closed the connection early: {}", self.name, last_line(&stderr))),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ssh_errors_are_classified() {
        let changed = "@ WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED! @\nHost key verification failed.";
        for (stderr, kind) in [
            (changed, Kind::HostKey),
            (
                "No ED25519 host key is known for x and you have requested strict checking.\nHost key verification failed.",
                Kind::HostKey,
            ),
            ("deck@x: Permission denied (publickey,password).", Kind::Auth),
            ("ssh: connect to host x port 22: Operation timed out", Kind::Unreachable),
            ("ssh: connect to host x port 22: No route to host", Kind::Unreachable),
            ("ssh: Could not resolve hostname x.local: nodename nor servname provided", Kind::Unreachable),
            ("ssh: connect to host x port 22: Connection refused", Kind::Command),
            ("something new", Kind::Command),
        ] {
            assert_eq!(classify("x", stderr).kind, kind, "{stderr}");
        }
    }

    #[test]
    fn remote_words_cannot_carry_shell_syntax() {
        let ssh = Ssh::fresh("deck").unwrap();
        for bad in ["a b", "$(id)", "a;b", "`id`", "", "a'b", "a|b", "~"] {
            assert!(ssh.cmd(&[bad]).is_err(), "{bad}");
        }
        assert!(ssh.cmd(&["/home/deck/.local/bin/deckctl", "internal", "rpc"]).is_ok());
        assert!(Ssh::fresh("-oProxyCommand=id").is_err());
    }
}
