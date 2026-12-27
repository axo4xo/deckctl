use std::path::{Path, PathBuf};

use serde::Serialize;
use sha2::{Digest, Sha256};

use super::connect::{Facts, probe};
use crate::config::{Config, Editor, HostConfig};
use crate::error::{Error, Result};
use crate::paths;
use crate::platform::{Cmd, RealRunner, Runner, properties};
use crate::telemetry::hex;
use crate::transport::Ssh;

const ACTIVATE: &str = include_str!("../../deploy/activate.sh");
const UNINSTALL: &str = include_str!("../../deploy/uninstall.sh");
const ROLLBACK: &str = include_str!("../../deploy/rollback.sh");
const LINGER: &str = include_str!("../../deploy/linger.sh");
/// Lowest glibc the release build links against, see scripts/build.sh.
const GLIBC: (u32, u32) = (2, 31);

pub struct Bootstrap<'a> {
    pub config_path: &'a Path,
    pub config: &'a Config,
    pub name: &'a str,
    pub host: &'a HostConfig,
    pub binary: Option<PathBuf>,
    pub linger: bool,
    pub dry_run: bool,
}

#[derive(Debug, Serialize)]
pub struct Plan {
    pub release: String,
    pub size_bytes: usize,
    pub already_installed: bool,
    pub binary: String,
    pub previous: Option<String>,
    pub linger: Option<String>,
    pub applied: bool,
}

pub fn bootstrap(request: &Bootstrap, progress: &mut dyn FnMut(&str)) -> Result<Plan> {
    let local = locate(request.binary.as_deref())?;
    let bytes = std::fs::read(&local).map_err(|e| Error::io(local.display(), e))?;
    check_elf(&bytes, &local)?;
    let digest = hex(&Sha256::digest(&bytes));
    let release = format!("{}-{}", crate::VERSION, &digest[..12]);

    progress("checking the target");
    let facts = probe(&request.host.ssh)?;
    check_target(request, &facts)?;
    let binary = format!("{}/.local/bin/deckctl", facts["home"]);
    let installed = facts.get("deckctl").is_some_and(|link| !link.is_empty());
    let mut plan = Plan {
        already_installed: false,
        size_bytes: bytes.len(),
        binary: binary.clone(),
        previous: None,
        linger: None,
        applied: false,
        release,
    };
    let ssh = Ssh::new(&request.host.ssh)?;
    if installed {
        let listing =
            ssh.run(&ssh.cmd(&["sha256sum", &format!(".local/share/deckctl/releases/{}/deckctl", plan.release)])?)?;
        plan.already_installed = listing.stdout.starts_with(&digest);
    }
    if request.dry_run {
        return Ok(plan);
    }
    if !plan.already_installed {
        progress(&format!("uploading {:.1} MB", bytes.len() as f64 / 1e6));
        upload(&ssh, &local, &plan.release)?;
    }
    progress("verifying and activating");
    let output = ssh.script(ACTIVATE, &[&plan.release, &digest])?;
    plan.previous = properties(&output).get("previous").filter(|p| !p.is_empty()).map(|p| p.to_string());

    progress("merging the host's own config");
    push_config(&ssh, &binary, &request.config.for_host(request.name)?)?;
    if request.linger {
        plan.linger = Some(ssh.script(LINGER, &["enable"])?.trim().to_string());
    }
    let mut editor = Editor::open(request.config_path)?;
    editor.set(&["host", request.name, "binary"], binary.as_str())?;
    editor.save(request.config_path)?;
    plan.applied = true;
    Ok(plan)
}

pub fn push_config(ssh: &Ssh, binary: &str, config: &Config) -> Result<()> {
    let cmd = ssh.cmd(&[binary, "internal", "merge-config"])?.stdin(config.to_toml()?);
    let output = ssh.run(&cmd)?;
    if output.ok() {
        return Ok(());
    }
    Err(Error::command(format!("the host rejected its config: {}", output.stderr.trim())))
}

fn check_target(request: &Bootstrap, facts: &Facts) -> Result<()> {
    if facts["arch"] != "x86_64" {
        return Err(Error::unsupported(format!("{} is {}, this build needs x86_64", request.name, facts["arch"])));
    }
    let glibc = facts.get("glibc").and_then(|v| {
        let (major, minor) = v.split_once('.')?;
        Some((major.parse::<u32>().ok()?, minor.parse::<u32>().ok()?))
    });
    match glibc {
        Some(version) if version >= GLIBC => {}
        Some((major, minor)) => {
            return Err(Error::unsupported(format!("glibc {major}.{minor} is older than {}.{}", GLIBC.0, GLIBC.1)));
        }
        None => return Err(Error::unsupported("the target has no recognizable glibc")),
    }
    if request.host.identity.as_ref().is_some_and(|expected| *expected != facts["machine"]) {
        return Err(Error::refused(format!("{} is not the machine you connected before", request.host.ssh)));
    }
    Ok(())
}

fn check_elf(bytes: &[u8], path: &Path) -> Result<()> {
    const X86_64: [u8; 2] = [0x3e, 0];
    let valid = bytes.starts_with(b"\x7fELF\x02\x01") && bytes.get(18..20) == Some(&X86_64);
    if valid {
        return Ok(());
    }
    Err(Error::usage(format!("{} is not a Linux x86-64 program", path.display())).hint("run scripts/build.sh"))
}

fn locate(explicit: Option<&Path>) -> Result<PathBuf> {
    let candidates = match explicit {
        Some(path) => vec![path.to_path_buf()],
        None => {
            let name = "x86_64-unknown-linux-gnu/deckctl";
            let near = std::env::current_exe().ok().and_then(|exe| {
                exe.canonicalize()
                    .ok()?
                    .ancestors()
                    .find_map(|dir| Some(dir.join("dist").join(name)).filter(|p| p.exists()))
            });
            near.into_iter().chain([paths::data_dir()?.join(name)]).collect()
        }
    };
    candidates.into_iter().find(|path| path.is_file()).ok_or_else(|| {
        Error::not_found("no Linux build of deckctl found").hint("run scripts/build.sh, or pass --binary <path>")
    })
}

fn upload(ssh: &Ssh, local: &Path, release: &str) -> Result<()> {
    let local = local
        .to_str()
        .filter(|p| !p.contains(['"', '\n']))
        .ok_or_else(|| Error::usage("unusual characters in the binary path"))?;
    let releases = ".local/share/deckctl/releases";
    let mut batch = String::new();
    for dir in [".local", ".local/share", ".local/share/deckctl", releases, &format!("{releases}/{release}")] {
        // The leading dash lets sftp continue when the directory exists.
        batch += &format!("-mkdir {dir}\n");
    }
    batch += &format!("put \"{local}\" {releases}/{release}/deckctl.partial\n");
    let args = ssh.options().iter().cloned().chain(["-b", "-", &ssh.target].map(String::from));
    RealRunner.check(&Cmd::new("sftp", args).stdin(batch).timeout(180)).map(drop)
}

pub fn rollback(host: &HostConfig) -> Result<String> {
    Ok(Ssh::new(&host.ssh)?.script(ROLLBACK, &[])?.trim().to_string())
}

/// Removes what bootstrap installed. State and config stay unless `purge` is set.
pub fn uninstall(host: &HostConfig, purge: bool) -> Result<String> {
    let mode = if purge { "purge" } else { "keep-data" };
    Ok(Ssh::new(&host.ssh)?.script(UNINSTALL, &[mode])?.trim().to_string())
}
