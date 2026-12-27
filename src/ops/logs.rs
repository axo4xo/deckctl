use std::io::{BufRead, BufReader};
use std::process::{Child, Stdio};
use std::sync::Mutex;

use crate::error::{Error, Result};
use crate::platform::Cmd;
use crate::protocol::{Event, Level};
use crate::transport::OnEvent;

static CHILD: Mutex<Option<Child>> = Mutex::new(None);

pub fn stop_child() {
    if let Some(mut child) = CHILD.lock().ok().and_then(|mut child| child.take()) {
        let _ = child.kill();
        let _ = child.wait();
    }
}

/// Passes a program's lines on as they appear.
pub fn stream(cmd: Cmd, on_event: OnEvent) -> Result<()> {
    let mut child = cmd
        .command()
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| Error::io(&cmd.program, e))?;
    let stdout = child.stdout.take();
    *CHILD.lock().map_err(|_| Error::command("log reader is busy"))? = Some(child);
    if let Some(stdout) = stdout {
        for line in BufReader::new(stdout).split(b'\n').map_while(std::result::Result::ok) {
            on_event(Event::new(Level::Output, String::from_utf8_lossy(&line)));
        }
    }
    stop_child();
    Ok(())
}
