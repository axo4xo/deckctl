use std::sync::Mutex;
use std::time::Duration;

use serde_json::Value;

use super::{OnEvent, Transport};
use crate::error::Result;
use crate::protocol::Envelope;

type Answer = Box<dyn Fn(&Envelope) -> Result<Value> + Send + Sync>;

/// Lets CLI tests run before any Deck is reachable.
pub struct FakeTransport {
    answer: Answer,
    pub seen: Mutex<Vec<Envelope>>,
}

impl FakeTransport {
    pub fn new(answer: impl Fn(&Envelope) -> Result<Value> + Send + Sync + 'static) -> Self {
        Self { answer: Box::new(answer), seen: Mutex::default() }
    }
}

impl Transport for FakeTransport {
    fn call(&self, envelope: &Envelope, _timeout: Duration, _on_event: OnEvent) -> Result<Value> {
        // Prove the message survives the wire format, not just the in-memory type.
        let wire: Envelope = serde_json::from_slice(&serde_json::to_vec(envelope)?)?;
        self.seen.lock().unwrap().push(wire.clone());
        (self.answer)(&wire)
    }
}
