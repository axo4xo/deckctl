//! Runs external programs with a deadline. Tests swap in `FakeRunner`.
use std::io::{Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::error::{Error, Result};

#[derive(Debug, Clone)]
pub struct Cmd {
    pub program: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub stdin: Vec<u8>,
    pub timeout: Duration,
}

impl Cmd {
    pub fn new<S: Into<String>>(program: &str, args: impl IntoIterator<Item = S>) -> Self {
        Self {
            program: program.to_string(),
            args: args.into_iter().map(Into::into).collect(),
            env: vec![("LC_ALL".into(), "C".into())],
            stdin: Vec::new(),
            timeout: Duration::from_secs(10),
        }
    }

    pub fn timeout(mut self, seconds: u64) -> Self {
        self.timeout = Duration::from_secs(seconds);
        self
    }

    pub fn env(mut self, key: &str, value: impl Into<String>) -> Self {
        self.env.push((key.into(), value.into()));
        self
    }

    pub fn stdin(mut self, bytes: impl Into<Vec<u8>>) -> Self {
        self.stdin = bytes.into();
        self
    }

    pub fn line(&self) -> String {
        std::iter::once(&self.program).chain(&self.args).cloned().collect::<Vec<_>>().join(" ")
    }

    pub fn command(&self) -> Command {
        let mut command = Command::new(&self.program);
        command.args(&self.args).envs(self.env.iter().map(|(k, v)| (k, v)));
        command
    }
}

#[derive(Debug, Clone, Default)]
pub struct Output {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

impl Output {
    pub fn ok(&self) -> bool {
        self.code == Some(0)
    }
}

pub trait Runner: Send + Sync {
    fn run(&self, cmd: &Cmd) -> Result<Output>;

    /// Stdout of a successful run, or an error that quotes the last stderr line.
    fn check(&self, cmd: &Cmd) -> Result<String> {
        let output = self.run(cmd)?;
        if output.ok() {
            return Ok(output.stdout);
        }
        let detail = output.stderr.lines().chain(output.stdout.lines()).rfind(|l| !l.trim().is_empty());
        Err(Error::command(format!(
            "{} failed: {}",
            cmd.program,
            detail.unwrap_or("no error output").trim()
        )))
    }
}

pub struct RealRunner;

impl Runner for RealRunner {
    fn run(&self, cmd: &Cmd) -> Result<Output> {
        let mut child = cmd
            .command()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| match e.kind() {
                std::io::ErrorKind::NotFound => {
                    Error::unsupported(format!("{} is not installed", cmd.program))
                }
                _ => Error::io(&cmd.program, e),
            })?;
        let mut stdin = child.stdin.take();
        let mut stdout = child.stdout.take();
        let mut stderr = child.stderr.take();
        std::thread::scope(|scope| {
            scope.spawn(move || {
                if let Some(pipe) = stdin.as_mut() {
                    let _ = pipe.write_all(&cmd.stdin);
                }
            });
            let out = scope.spawn(move || drain(stdout.as_mut()));
            let err = scope.spawn(move || drain(stderr.as_mut()));
            let status = wait(&mut child, cmd.timeout);
            let stdout = out.join().unwrap_or_default();
            let stderr = err.join().unwrap_or_default();
            match status? {
                Some(status) => Ok(Output { code: status.code(), stdout, stderr }),
                None => Err(Error::timeout(format!(
                    "{} did not finish within {} s",
                    cmd.program,
                    cmd.timeout.as_secs()
                ))),
            }
        })
    }
}

fn drain(pipe: Option<&mut impl Read>) -> String {
    let mut bytes = Vec::new();
    if let Some(pipe) = pipe {
        let _ = pipe.read_to_end(&mut bytes);
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// `None` after the deadline, with the child killed.
pub fn wait(child: &mut Child, timeout: Duration) -> Result<Option<std::process::ExitStatus>> {
    let deadline = Instant::now() + timeout;
    let mut pause = Duration::from_millis(1);
    loop {
        if let Some(status) = child.try_wait().map_err(|e| Error::io("wait", e))? {
            return Ok(Some(status));
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Ok(None);
        }
        std::thread::sleep(pause);
        pause = (pause * 2).min(Duration::from_millis(25));
    }
}

type Rule = (String, Box<dyn Fn(&Cmd) -> Result<Output> + Send + Sync>);

/// Answers commands by prefix and records every call.
#[derive(Default)]
pub struct FakeRunner {
    rules: Vec<Rule>,
    calls: Mutex<Vec<String>>,
}

impl FakeRunner {
    pub fn on(self, prefix: &str, stdout: &str) -> Self {
        let output = Output { code: Some(0), stdout: stdout.into(), stderr: String::new() };
        self.on_call(prefix, move |_| Ok(output.clone()))
    }

    pub fn fail(self, prefix: &str, code: i32, stderr: &str) -> Self {
        let output = Output { code: Some(code), stdout: String::new(), stderr: stderr.into() };
        self.on_call(prefix, move |_| Ok(output.clone()))
    }

    pub fn on_call(
        mut self,
        prefix: &str,
        answer: impl Fn(&Cmd) -> Result<Output> + Send + Sync + 'static,
    ) -> Self {
        self.rules.push((prefix.to_string(), Box::new(answer)));
        self
    }

    pub fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }

    pub fn called(&self, part: &str) -> bool {
        self.calls().iter().any(|call| call.contains(part))
    }
}

impl Runner for FakeRunner {
    fn run(&self, cmd: &Cmd) -> Result<Output> {
        let line = cmd.line();
        self.calls.lock().unwrap().push(line.clone());
        match self.rules.iter().rev().find(|(prefix, _)| line.starts_with(prefix)) {
            Some((_, answer)) => answer(cmd),
            None => Err(Error::unsupported(format!("{} is not installed", cmd.program))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn captures_output_and_exit_code() {
        let output = RealRunner.run(&Cmd::new("sh", ["-c", "cat; echo err >&2; exit 3"]).stdin("hi")).unwrap();
        assert_eq!((output.code, output.stdout.as_str(), output.stderr.as_str()), (Some(3), "hi", "err\n"));
    }

    #[test]
    fn a_hanging_program_is_stopped() {
        let started = Instant::now();
        let error = RealRunner.run(&Cmd::new("sleep", ["30"]).timeout(0)).unwrap_err();
        assert_eq!(error.kind, crate::error::Kind::Timeout);
        assert!(started.elapsed() < Duration::from_secs(5));
    }
}
