use std::time::Duration;

use serde_json::Value;

use super::{OnEvent, Transport};
use crate::error::Result;
use crate::ops;
use crate::protocol::Envelope;

/// Runs the operation in this process, so the Deck works without a network.
pub struct LocalTransport;

impl Transport for LocalTransport {
    fn call(&self, envelope: &Envelope, _timeout: Duration, on_event: OnEvent) -> Result<Value> {
        ops::handle(&ops::Context::real()?, envelope, on_event)
    }
}
