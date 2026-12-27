//! How a request reaches a machine. A daemon, dashboard or plugin can add another `Transport`.
mod fake;
mod local;
mod ssh;

use std::time::Duration;

use serde::de::DeserializeOwned;
use serde_json::Value;

pub use fake::FakeTransport;
pub use local::LocalTransport;
pub use ssh::{Ssh, SshTransport, classify};

use crate::config::HostConfig;
use crate::error::Result;
use crate::protocol::{Envelope, Event};

pub type OnEvent<'a> = &'a mut dyn FnMut(Event);

pub trait Transport {
    fn call(&self, envelope: &Envelope, timeout: Duration, on_event: OnEvent) -> Result<Value>;
}

pub fn for_host(name: &str, host: &HostConfig) -> Result<Box<dyn Transport>> {
    if host.local {
        return Ok(Box::new(LocalTransport));
    }
    Ok(Box::new(SshTransport::new(name, host)?))
}

pub fn call_as<T: DeserializeOwned>(
    transport: &dyn Transport,
    envelope: &Envelope,
    timeout: Duration,
    on_event: OnEvent,
) -> Result<T> {
    Ok(serde_json::from_value(transport.call(envelope, timeout, on_event)?)?)
}
