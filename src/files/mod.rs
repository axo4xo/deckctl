//! Copies between this machine and a host with rsync over the same strict SSH options.
use std::path::Path;
use std::process::Stdio;

use serde::Serialize;

use crate::error::{Error, Result};
use crate::platform::{Cmd, RealRunner, Runner};
use crate::transport::Ssh;

/// macOS litters every folder it opens.
pub const ALWAYS_EXCLUDED: [&str; 2] = [".DS_Store", "._*"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Endpoint {
    Local(String),
    Remote { host: String, path: String },
}

impl Endpoint {
    /// `name:path` is remote only when `name` is a configured host, like in scp.
    pub fn parse(text: &str, is_host: impl Fn(&str) -> bool) -> Result<Self> {
        match text.split_once(':') {
            Some((host, path)) if is_host(host) => {
                Ok(Self::Remote { host: host.into(), path: remote_path(path)?.into() })
            }
            Some((host, _)) if !host.contains('/') => {
                Err(Error::usage(format!("\"{host}\" is not a host in your config")))
            }
            _ => Ok(Self::Local(text.into())),
        }
    }
}

/// A remote shell sees this path, so it must be made of harmless characters.
/// Names below it travel inside the rsync protocol and may contain anything.
pub fn remote_path(path: &str) -> Result<&str> {
    let relative = path.strip_prefix("~/").unwrap_or(path);
    let safe = relative.chars().all(|c| c.is_ascii_alphanumeric() || "/._-+@".contains(c));
    if path.is_empty() || !safe || relative.starts_with('-') || relative.split('/').any(|part| part == "..") {
        return Err(Error::usage(format!(
            "remote path \"{path}\" must be plain: letters, digits and / . _ - + @, no \"..\""
        )));
    }
    // An empty path means the home directory to rsync.
    Ok(if path == "~/" { "." } else { relative })
}

#[derive(Debug, Clone, Default)]
pub struct Options {
    pub delete: bool,
    pub exclude: Vec<String>,
    pub preview: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Changes {
    pub copied: Vec<String>,
    pub deleted: Vec<String>,
}

/// Exactly one side is remote. A trailing slash on `from` copies the content, as always in rsync.
pub fn transfer(ssh: &Ssh, from: &str, to: &str, options: &Options) -> Result<Changes> {
    let mut args = vec!["-a".to_string(), "-z".into(), "-i".into(), "-e".into(), remote_shell(ssh)?];
    if options.preview {
        args.push("-n".into());
    }
    if options.delete {
        args.push("--delete".into());
    }
    args.extend(ALWAYS_EXCLUDED.iter().map(|e| format!("--exclude={e}")));
    args.extend(options.exclude.iter().map(|e| format!("--exclude={e}")));
    args.extend(["--".into(), from.into(), to.into()]);
    let output = RealRunner.run(&Cmd::new("rsync", args).timeout(6 * 3600))?;
    match output.code {
        Some(0) => Ok(parse(&output.stdout)),
        // ssh reports its own failures with 255, rsync wraps that in 12.
        Some(12 | 255) => Err(crate::transport::classify(&ssh.target, &output.stderr)),
        _ => {
            let detail = output.stderr.lines().rfind(|l| !l.trim().is_empty()).unwrap_or("no error output");
            Err(Error::command(format!("rsync failed: {detail}")))
        }
    }
}

/// rsync splits this at spaces, so none of the parts may contain one.
fn remote_shell(ssh: &Ssh) -> Result<String> {
    if ssh.options().iter().any(|o| o.contains(char::is_whitespace)) {
        return Err(Error::unsupported("the state directory must not contain spaces"));
    }
    Ok(format!("ssh {}", ssh.options().join(" ")))
}

fn parse(itemized: &str) -> Changes {
    let mut changes = Changes::default();
    for line in itemized.lines() {
        let Some((what, name)) = line.split_once(' ') else { continue };
        let name = name.trim_start().to_string();
        if what == "*deleting" {
            changes.deleted.push(name);
        } else if what.len() >= 9 && !name.ends_with('/') && matches!(what.as_bytes()[0], b'<' | b'>' | b'c') {
            changes.copied.push(name);
        }
    }
    changes
}

pub fn is_directory(path: &str) -> bool {
    Path::new(path).is_dir()
}

/// For programs whose output belongs on the user's terminal, such as builds.
pub fn run_visibly(argv: &[String], directory: &Path) -> Result<()> {
    let (program, args) = argv.split_first().ok_or_else(|| Error::config("the build command is empty"))?;
    let status = std::process::Command::new(program)
        .args(args)
        .current_dir(directory)
        .stdin(Stdio::null())
        // Our stdout may be a JSON document.
        .stdout(std::io::stderr())
        .status()
        .map_err(|e| Error::io(program, e))?;
    if status.success() {
        return Ok(());
    }
    Err(Error::command(format!("`{}` failed with {status}", argv.join(" "))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoints() {
        let parse = |text| Endpoint::parse(text, |h| h == "deck");
        assert_eq!(parse("./build/").unwrap(), Endpoint::Local("./build/".into()));
        assert_eq!(parse("./odd:name").unwrap(), Endpoint::Local("./odd:name".into()));
        let remote = |path: &str| Endpoint::Remote { host: "deck".into(), path: path.into() };
        assert_eq!(parse("deck:~/Games/test-build/").unwrap(), remote("Games/test-build/"));
        assert_eq!(parse("deck:~/").unwrap(), remote("."));
        assert_eq!(parse("deck:/tmp/x").unwrap(), remote("/tmp/x"));
        assert!(parse("other:~/x").is_err());
        for bad in ["", "~/$(id)", "a b", "a;b", "~/../x", "-rf", "~root/x", "`x`", "a'b", "a\nb"] {
            assert!(remote_path(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn itemized_changes() {
        let changes =
            parse("*deleting old\ncd+++++++ b/\n>f+++++++ b/a file\n.d..t.... ./\n<f.st.... c\ncL+++++++ l -> c\n");
        assert_eq!(changes.deleted, ["old"]);
        assert_eq!(changes.copied, ["b/a file", "c", "l -> c"]);
    }
}
