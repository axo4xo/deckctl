//! Deck Control: a full-screen menu on the Deck itself. It only submits the same jobs as the CLI,
//! so closing it never stops anything.
mod draw;
mod input;
mod install;
mod menu;

use std::io::Write;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use crossterm::{cursor, execute, terminal};
use serde_json::Value;

pub use input::Input;
pub use install::{Installed, NAME, install, is_own_launcher, uninstall};
use menu::{Effect, Menu, Message};

use crate::config::Config;
use crate::error::{Error, Result};
use crate::modes::jobs::{self, Status};
use crate::modes::{Action, actions};
use crate::platform::Machine;

const TICK: Duration = Duration::from_millis(100);
const REFRESH: Duration = Duration::from_secs(3);

/// Restores the terminal even after a panic.
struct Screen;

impl Screen {
    fn open() -> Result<Self> {
        terminal::enable_raw_mode().map_err(|e| Error::io("terminal", e))?;
        execute!(std::io::stdout(), terminal::EnterAlternateScreen, cursor::Hide)
            .map_err(|e| Error::io("terminal", e))?;
        Ok(Self)
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        let _ = execute!(std::io::stdout(), cursor::Show, terminal::LeaveAlternateScreen);
        let _ = terminal::disable_raw_mode();
    }
}

pub fn run(machine: &Machine) -> Result<()> {
    let _screen = Screen::open()?;
    let (sender, messages) = mpsc::channel();
    input::keyboard(sender.clone());
    input::gamepads(machine.clone(), sender.clone());
    std::thread::spawn({
        let (machine, sender) = (machine.clone(), sender.clone());
        move || {
            while sender.send(Message::Status(menu::summary(&machine, &config()))).is_ok() {
                std::thread::sleep(REFRESH);
            }
        }
    });
    let mut menu = Menu::default();
    let mut shown = String::new();
    loop {
        let size = terminal::size().unwrap_or((80, 24));
        let frame = draw::frame(&menu, size, Instant::now());
        if frame != shown {
            let mut out = std::io::stdout().lock();
            let _ = out.write_all(frame.as_bytes()).and_then(|()| out.flush());
            shown = frame;
        }
        let effect = match messages.recv_timeout(TICK) {
            Ok(message) => menu.handle(message, Instant::now()),
            Err(RecvTimeoutError::Timeout) => menu.tick(Instant::now()),
            Err(RecvTimeoutError::Disconnected) => return Err(Error::command("lost every input device")),
        };
        match effect {
            Effect::None => {}
            Effect::Quit => return Ok(()),
            Effect::Submit(action) => {
                // systemd owns it from here, so this program and its window may go away.
                jobs::submit(machine, &jobs::new_key()?, action)?;
                return Ok(());
            }
            Effect::Follow(action) => follow(machine.clone(), action, sender.clone()),
            Effect::Recover => finish(machine, &sender, actions::recover),
            Effect::CheckWork => {
                finish(machine, &sender, |machine| actions::work_ready(machine, &config()).map(|()| Value::Null))
            }
        }
    }
}

fn finish(machine: &Machine, sender: &Sender<Message>, work: impl Fn(&Machine) -> Result<Value> + Send + 'static) {
    let (machine, sender) = (machine.clone(), sender.clone());
    std::thread::spawn(move || sender.send(Message::Finished(work(&machine))));
}

fn config() -> Config {
    Config::load_default().unwrap_or_default()
}

/// Runs a job in systemd and reports its progress here for as long as somebody watches.
fn follow(machine: Machine, action: Action, sender: Sender<Message>) {
    std::thread::spawn(move || {
        let run = || -> Result<Value> {
            let job = jobs::submit(&machine, &jobs::new_key()?, action)?;
            let job = jobs::follow(&machine, &job.id, &mut |event| {
                let _ = sender.send(Message::Progress(event.message));
            })?;
            match (job.status, job.error) {
                (Status::Done, _) => Ok(job.result.unwrap_or_default()),
                (_, Some(error)) => Err(error),
                _ => Err(Error::command("the operation ended without a result")),
            }
        };
        let _ = sender.send(Message::Finished(run()));
    });
}
