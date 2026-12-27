//! Operations as executed on the machine they affect, whether requested locally or over SSH.
mod doctor;

use std::io::{Read, Write};
use std::time::Duration;

use serde::Serialize;
use serde_json::Value;

use crate::config::Config;
use crate::error::Result;
use crate::platform::Machine;
use crate::protocol::{Envelope, Event, Frame, Hello, PROTOCOL, Request};
use crate::telemetry;
use crate::transport::OnEvent;

pub struct Context {
    pub machine: Machine,
    pub config: Config,
}

impl Context {
    /// A missing or broken config must not block status or recovery, so fall back to an empty one.
    pub fn real() -> Result<Self> {
        Ok(Self { machine: Machine::real()?, config: Config::load_default().unwrap_or_default() })
    }
}

pub fn handle(context: &Context, envelope: &Envelope, _on_event: OnEvent) -> Result<Value> {
    envelope.check_version()?;
    let machine = &context.machine;
    match &envelope.request {
        Request::Hello => json(Hello {
            version: crate::VERSION.into(),
            commit: crate::COMMIT.into(),
            protocol: PROTOCOL,
            identity: telemetry::identity(machine),
        }),
        Request::Status => json(telemetry::gather(machine)),
        Request::Doctor => json(doctor::run(context)),
        Request::Processes { limit } => {
            json(telemetry::processes(machine, (*limit).min(200), Duration::from_millis(500)))
        }
    }
}

fn json(value: impl Serialize) -> Result<Value> {
    Ok(serde_json::to_value(value)?)
}

/// `deckctl internal rpc`: one request on stdin, frames on stdout.
pub fn serve_stdio() -> Result<()> {
    let mut input = Vec::new();
    std::io::stdin()
        .take(4 << 20)
        .read_to_end(&mut input)
        .map_err(|e| crate::error::Error::io("stdin", e))?;
    let answer = serde_json::from_slice::<Envelope>(&input)
        .map_err(Into::into)
        .and_then(|envelope| {
            handle(&Context::real()?, &envelope, &mut |event: Event| send(&Frame::Event { event }))
        });
    send(&match answer {
        Ok(data) => Frame::Done { data },
        Err(error) => Frame::Failed { error },
    });
    Ok(())
}

/// A vanished client is not an error, the accepted work continues without it.
fn send(frame: &Frame) {
    if let Ok(mut line) = serde_json::to_vec(frame) {
        line.push(b'\n');
        let mut stdout = std::io::stdout().lock();
        let _ = stdout.write_all(&line).and_then(|()| stdout.flush());
    }
}
