//! One frame as text. White on black at a large font size, with the selection inverted.
use std::fmt::Write;
use std::time::Instant;

use super::menu::{Menu, View, way_back};

const WIDTH: usize = 62;
const MARGIN: usize = 3;
// Fixed colors, because terminal themes turn bold black into gray.
const TEXT: &str = "\x1b[0;38;2;236;239;244;48;2;0;0;0m";
const BOLD: &str = "\x1b[1;38;2;255;255;255m";
const SELECTED: &str = "\x1b[1;38;2;0;0;0;48;2;120;200;255m";
const WARNING: &str = "\x1b[1;38;2;255;200;80m";

fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for word in text.split_whitespace() {
        match lines.last_mut() {
            Some(line) if line.chars().count() + 1 + word.chars().count() <= width => {
                line.push(' ');
                line.push_str(word);
            }
            _ => lines.push(word.to_string()),
        }
    }
    lines
}

fn shorten(text: &str, width: usize) -> String {
    if text.chars().count() <= width {
        text.into()
    } else {
        text.chars().take(width.saturating_sub(3)).collect::<String>() + "..."
    }
}

/// (style, text) per line, already wrapped.
type Lines = Vec<(&'static str, String)>;

fn body(menu: &Menu, width: usize, room: usize, now: Instant) -> (Lines, &'static str) {
    let mut lines: Lines = Vec::new();
    let add = |lines: &mut Lines, style, text: &str| {
        lines.extend(wrap(text, width).into_iter().map(|l| (style, l)));
    };
    let hint = match &menu.view {
        View::List { items, selected } => {
            for (index, item) in items.iter().enumerate() {
                if index == *selected {
                    lines.push((SELECTED, format!(" {:<1$}", item.title(), width - 1)));
                } else {
                    lines.push(("", format!(" {}", item.title())));
                }
            }
            lines.push(("", String::new()));
            add(&mut lines, "", items[*selected].explanation());
            "D-pad  move     A  select     B  back"
        }
        View::Countdown { title, ends, .. } => {
            add(&mut lines, BOLD, title);
            lines.push(("", String::new()));
            let left = ends.saturating_duration_since(now).as_secs_f32().ceil() as u64;
            add(&mut lines, WARNING, &format!("The screen turns off in {left} s."));
            lines.push(("", String::new()));
            add(&mut lines, "", &way_back());
            "B  cancel"
        }
        View::Confirm { title, text, .. } => {
            add(&mut lines, BOLD, title);
            lines.push(("", String::new()));
            add(&mut lines, "", text);
            "A  stop hosting     B  keep it running"
        }
        View::Working { title, lines: progress, .. } => {
            add(&mut lines, BOLD, title);
            lines.push(("", String::new()));
            let mut log: Lines = Vec::new();
            progress.iter().for_each(|line| add(&mut log, "", line));
            if log.is_empty() {
                add(&mut log, "", "One moment...");
            }
            let skip = log.len().saturating_sub(room.saturating_sub(3).max(1));
            lines.extend(log.into_iter().skip(skip));
            "B  close, the work continues"
        }
        View::Text { title, lines: text } => {
            add(&mut lines, BOLD, title);
            lines.push(("", String::new()));
            text.iter().for_each(|line| add(&mut lines, "", line));
            "A or B  back"
        }
    };
    (lines, hint)
}

pub fn frame(menu: &Menu, (columns, rows): (u16, u16), now: Instant) -> String {
    let (columns, rows) = (usize::from(columns.max(20)), usize::from(rows.max(8)));
    let width = WIDTH.min(columns - 2 * MARGIN.min(columns / 8));
    let left = " ".repeat((columns - width) / 2);
    let (body, hint) = body(menu, width, rows.saturating_sub(7), now);
    let mut screen: Lines = vec![("", String::new())];
    let title = "Deck Control";
    let power = shorten(&menu.summary.power, width.saturating_sub(title.len() + 2));
    screen.push((BOLD, format!("{title}{power:>0$}", width - title.len())));
    screen.push(("", shorten(&menu.summary.headline, width)));
    screen.push(("", String::new()));
    screen.extend(body);
    screen.truncate(rows - 2);
    screen.resize(rows - 2, ("", String::new()));
    screen.push(("", shorten(hint, width)));
    // Home and per-line clearing instead of a full clear, which would flicker.
    let mut out = String::from("\x1b[H");
    for (style, text) in &screen {
        let _ = write!(out, "{TEXT}{left}{style}{text}{TEXT}\x1b[K\r\n");
    }
    out + "\x1b[J"
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::control::Input;
    use crate::control::menu::Message;

    fn visible(frame: &str) -> Vec<String> {
        let mut text = String::new();
        let mut chars = frame.chars();
        while let Some(c) = chars.next() {
            if c == '\x1b' {
                chars.by_ref().find(|c| c.is_ascii_alphabetic());
            } else {
                text.push(c);
            }
        }
        text.split("\r\n").map(String::from).collect()
    }

    #[test]
    fn frames_fit_any_terminal_and_keep_the_hint_visible() {
        for size in [(64, 20), (80, 24), (30, 10), (200, 60), (1, 1)] {
            let mut menu = Menu::default();
            menu.summary.headline = "minecraft: running, 3 of 12 players and a very long text ".repeat(3);
            for _ in 0..6 {
                let lines = visible(&frame(&menu, size, Instant::now()));
                assert!(lines.len() <= usize::from(size.1.max(8)), "{size:?}");
                assert!(lines.iter().all(|l| l.chars().count() <= usize::from(size.0.max(20))), "{size:?} {lines:?}");
                assert!(lines.iter().any(|l| l.contains("select") || size.0 < 40), "{size:?} {lines:?}");
                menu.handle(Message::Input(Input::Down), Instant::now());
            }
        }
    }
}
