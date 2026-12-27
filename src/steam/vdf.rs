//! Just enough of Valve's text format to read manifests.
use crate::error::{Error, Result};

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Text(String),
    Block(Vec<(String, Value)>),
}

impl Value {
    pub fn text(&self) -> Option<&str> {
        match self {
            Value::Text(text) => Some(text),
            Value::Block(_) => None,
        }
    }

    pub fn entries(&self) -> Option<&[(String, Value)]> {
        match self {
            Value::Block(entries) => Some(entries),
            Value::Text(_) => None,
        }
    }

    pub fn get(&self, key: &str) -> Option<&Value> {
        self.entries()?.iter().find(|(k, _)| k.eq_ignore_ascii_case(key)).map(|(_, v)| v)
    }
}

enum Token {
    Text(String),
    Open,
    Close,
}

pub fn parse(text: &str) -> Result<Value> {
    let mut chars = text.chars().peekable();
    let mut stack: Vec<Vec<(String, Value)>> = vec![Vec::new()];
    let mut keys: Vec<String> = Vec::new();
    let mut key: Option<String> = None;
    let broken = || Error::protocol("damaged Steam file");
    while let Some(token) = next(&mut chars)? {
        match (token, key.take()) {
            (Token::Text(text), None) => key = Some(text),
            (Token::Text(text), Some(name)) => stack.last_mut().ok_or_else(broken)?.push((name, Value::Text(text))),
            (Token::Open, Some(name)) => {
                keys.push(name);
                stack.push(Vec::new());
            }
            (Token::Close, None) if stack.len() > 1 => {
                let block = stack.pop().ok_or_else(broken)?;
                let name = keys.pop().ok_or_else(broken)?;
                stack.last_mut().ok_or_else(broken)?.push((name, Value::Block(block)));
            }
            _ => return Err(broken()),
        }
    }
    match (stack.pop(), stack.is_empty(), key) {
        (Some(top), true, None) => Ok(Value::Block(top)),
        _ => Err(broken()),
    }
}

fn next(chars: &mut std::iter::Peekable<std::str::Chars>) -> Result<Option<Token>> {
    loop {
        match chars.next() {
            None => return Ok(None),
            Some('{') => return Ok(Some(Token::Open)),
            Some('}') => return Ok(Some(Token::Close)),
            Some('/') if chars.peek() == Some(&'/') => while chars.next_if(|c| *c != '\n').is_some() {},
            Some('"') => {
                let mut text = String::new();
                loop {
                    match chars.next() {
                        Some('"') => return Ok(Some(Token::Text(text))),
                        Some('\\') => match chars.next() {
                            Some('n') => text.push('\n'),
                            Some('t') => text.push('\t'),
                            Some(other) => text.push(other),
                            None => return Err(Error::protocol("damaged Steam file")),
                        },
                        Some(other) => text.push(other),
                        None => return Err(Error::protocol("damaged Steam file")),
                    }
                }
            }
            Some(c) if c.is_whitespace() => {}
            Some(_) => return Err(Error::protocol("damaged Steam file")),
        }
    }
}
