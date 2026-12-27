//! `deckctl docker`: the docker command of this machine, with the Deck's Podman behind it.
use std::io::ErrorKind;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::process::Command;

use super::app::{App, QUICK};
use crate::error::{Error, Result};
use crate::paths;
use crate::protocol::Request;
use crate::transport::Ssh;

/// Replaces this process, so docker keeps the terminal, its signals and its exit code.
pub fn run(app: &App, args: &[String]) -> Result<()> {
    app.refuse_dry_run()?;
    let (name, host) = app.host()?;
    if host.local {
        return Err(Error::io("podman", Command::new("podman").args(args).exec()));
    }
    let remote: String = app.call(Request::Containers, QUICK)?;
    let local = paths::state_dir()?.join("ssh").join(format!("docker-{name}.sock"));
    // Lives as long as the shared SSH connection, so a second command finds it ready.
    if UnixStream::connect(&local).is_err() {
        let _ = std::fs::remove_file(&local);
        Ssh::new(&host.ssh)?.forward(&local, &remote)?;
    }
    let mut docker = Command::new("docker");
    docker.args(args).env("DOCKER_HOST", format!("unix://{}", local.display()));
    for other_target in ["DOCKER_CONTEXT", "DOCKER_TLS_VERIFY", "DOCKER_CERT_PATH"] {
        docker.env_remove(other_target);
    }
    // Podman has no BuildKit. docker would start one in a container and keep the image in there.
    if std::env::var_os("DOCKER_BUILDKIT").is_none() {
        docker.env("DOCKER_BUILDKIT", "0");
    }
    let error = docker.exec();
    if error.kind() == ErrorKind::NotFound {
        return Err(Error::unsupported("there is no `docker` command on this machine")
            .hint("brew install docker docker-compose, Docker Desktop is not needed"));
    }
    Err(Error::io("docker", error))
}
