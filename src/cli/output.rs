//! Machine output goes to stdout, progress and errors to stderr.
use std::io::{IsTerminal, Write};

use serde::Serialize;
use serde_json::json;

use crate::error::Error;
use crate::protocol::{Event, Level};

/// Version of the JSON documents, separate from the config and wire formats.
const OUTPUT_SCHEMA: u32 = 1;

pub fn json<T: Serialize>(value: &T) {
    text(&format!("{}\n", json!({ "schema": OUTPUT_SCHEMA, "ok": true, "data": value })));
}

/// Ignores a closed pipe, as in `deckctl status | head`.
pub fn text(text: &str) {
    let mut stdout = std::io::stdout().lock();
    let _ = stdout.write_all(text.as_bytes()).and_then(|()| stdout.flush());
}

pub fn error(error: &Error, as_json: bool) {
    if as_json {
        text(&format!("{}\n", json!({ "schema": OUTPUT_SCHEMA, "ok": false, "error": error })));
        return;
    }
    eprintln!("{} {error}", paint(Color::Red, "error:", Stream::Stderr));
    if let Some(hint) = &error.hint {
        eprintln!("  hint: {hint}");
    }
}

pub fn progress(message: &str) {
    eprintln!("{} {message}", paint(Color::Dim, "..", Stream::Stderr));
}

pub fn event(event: &Event) {
    match event.level {
        Level::Output => text(&format!("{}\n", event.message)),
        Level::Info => progress(&event.message),
        Level::Warn => eprintln!("{} {}", paint(Color::Yellow, "warning:", Stream::Stderr), event.message),
        Level::Error => eprintln!("{} {}", paint(Color::Red, "failed:", Stream::Stderr), event.message),
    }
}

#[derive(Clone, Copy)]
pub enum Color {
    Red,
    Green,
    Yellow,
    Bold,
    Dim,
}

#[derive(Clone, Copy)]
pub enum Stream {
    Stdout,
    Stderr,
}

pub fn paint(color: Color, text: &str, stream: Stream) -> String {
    let terminal = match stream {
        Stream::Stdout => std::io::stdout().is_terminal(),
        Stream::Stderr => std::io::stderr().is_terminal(),
    };
    if !terminal || std::env::var_os("NO_COLOR").is_some() {
        return text.to_string();
    }
    let code = match color {
        Color::Red => 31,
        Color::Green => 32,
        Color::Yellow => 33,
        Color::Bold => 1,
        Color::Dim => 2,
    };
    format!("\x1b[{code}m{text}\x1b[0m")
}
