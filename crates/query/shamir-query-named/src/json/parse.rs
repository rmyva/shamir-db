//! Strict JSON without recursion: size, depth and number of values are bounded
//! before anything is built, and an object names each member once.

use shamir_collections::TFxSet;
use shamir_query_types::wire::preflight::raw_cursor::{MAX_RAW_WIRE_DEPTH, MAX_REQUEST_VALUES};

use super::number::{number_form, NumberForm, MAX_SAFE_INTEGER};
use super::place::{push_index, push_key};
use super::Json;
use crate::{NamedError, NamedErrorKind};

/// Largest named text, in bytes.
pub(crate) const MAX_BYTES: usize = 16 * 1024 * 1024;

/// Objects up to this size are checked for a repeated member without a set.
const SMALL_OBJECT: usize = 8;

/// Parse one JSON document.
pub(crate) fn parse(bytes: &[u8]) -> Result<Json, NamedError> {
    if bytes.len() > MAX_BYTES {
        return Err(NamedError::new(
            NamedErrorKind::Limit,
            "$",
            format!(
                "a named request or reply takes at most {MAX_BYTES} bytes, not {}",
                bytes.len()
            ),
        ));
    }
    Parser {
        bytes,
        at: 0,
        values: 0,
        open: Vec::new(),
    }
    .document()
}

/// A container whose end has not been read yet.
enum Open {
    Array(Vec<Json>),
    Object {
        entries: Vec<(String, Json)>,
        key: String,
    },
}

struct Parser<'b> {
    bytes: &'b [u8],
    at: usize,
    values: usize,
    open: Vec<Open>,
}

impl Parser<'_> {
    fn document(mut self) -> Result<Json, NamedError> {
        loop {
            let Some(mut value) = self.value()? else {
                continue;
            };
            // A finished value may finish the containers around it.
            loop {
                match self.open.pop() {
                    None => return self.end(value),
                    Some(Open::Array(mut items)) => {
                        items.push(value);
                        if self.another(b']', "`,` or `]`")? {
                            self.open.push(Open::Array(items));
                            break;
                        }
                        items.shrink_to_fit();
                        value = Json::Array(items);
                    }
                    Some(Open::Object { mut entries, key }) => {
                        entries.push((key, value));
                        if self.another(b'}', "`,` or `}`")? {
                            let key = self.key()?;
                            self.open.push(Open::Object { entries, key });
                            break;
                        }
                        self.refuse_repeated(&entries)?;
                        entries.shrink_to_fit();
                        value = Json::Object(entries);
                    }
                }
            }
        }
    }

    /// Read a value, or open a container and return `None`.
    fn value(&mut self) -> Result<Option<Json>, NamedError> {
        self.count()?;
        let value = match self.peek() {
            Some(b'{') => {
                self.enter()?;
                if self.eat(b'}') {
                    return Ok(Some(Json::Object(Vec::new())));
                }
                let key = self.key()?;
                self.open.push(Open::Object {
                    entries: Vec::new(),
                    key,
                });
                return Ok(None);
            }
            Some(b'[') => {
                self.enter()?;
                if self.eat(b']') {
                    return Ok(Some(Json::Array(Vec::new())));
                }
                self.open.push(Open::Array(Vec::new()));
                return Ok(None);
            }
            Some(b'"') => Json::Str(self.string()?),
            Some(b'-' | b'0'..=b'9') => self.number()?,
            _ if self.word("null") => Json::Null,
            _ if self.word("true") => Json::Bool(true),
            _ if self.word("false") => Json::Bool(false),
            _ => return Err(self.broken("expected a value")),
        };
        Ok(Some(value))
    }

    fn end(mut self, value: Json) -> Result<Json, NamedError> {
        match self.peek() {
            None => Ok(value),
            Some(_) => Err(self.broken("expected the end of the document")),
        }
    }

    /// Step into the container that starts here.
    fn enter(&mut self) -> Result<(), NamedError> {
        if self.open.len() >= MAX_RAW_WIRE_DEPTH {
            return Err(self.fail(
                NamedErrorKind::Limit,
                format!("nested deeper than {MAX_RAW_WIRE_DEPTH} levels"),
            ));
        }
        self.at += 1;
        Ok(())
    }

    /// Whether another element follows; otherwise `end` was read.
    fn another(&mut self, end: u8, expected: &str) -> Result<bool, NamedError> {
        if self.eat(b',') {
            Ok(true)
        } else if self.eat(end) {
            Ok(false)
        } else {
            Err(self.broken(&format!("expected {expected}")))
        }
    }

    /// `"name":` of the next member.
    fn key(&mut self) -> Result<String, NamedError> {
        self.count()?;
        if self.peek() != Some(b'"') {
            return Err(self.broken("expected a member name"));
        }
        let key = self.string()?;
        if !self.eat(b':') {
            return Err(self.broken("expected `:` after a member name"));
        }
        Ok(key)
    }

    fn string(&mut self) -> Result<String, NamedError> {
        let start = self.at;
        let mut end = start + 1;
        loop {
            match self.bytes.get(end) {
                Some(b'"') => break,
                Some(b'\\') => end += 2,
                Some(_) => end += 1,
                None => return Err(self.broken("a string is not closed")),
            }
        }
        self.at = end + 1;
        serde_json::from_slice(&self.bytes[start..self.at])
            .map_err(|_| self.broken("a string is not valid JSON text"))
    }

    fn number(&mut self) -> Result<Json, NamedError> {
        let start = self.at;
        let len = self.bytes[start..]
            .iter()
            .take_while(|byte| matches!(byte, b'0'..=b'9' | b'-' | b'+' | b'.' | b'e' | b'E'))
            .count();
        self.at += len;
        let text = std::str::from_utf8(&self.bytes[start..self.at]).unwrap_or_default();
        let form = number_form(text).ok_or_else(|| self.broken("a number is not valid JSON"))?;
        if form == NumberForm::Integer && text != "-0" {
            return match text.parse::<i64>() {
                Ok(value) if value.unsigned_abs() <= MAX_SAFE_INTEGER.unsigned_abs() => {
                    Ok(Json::Int(value))
                }
                _ => Err(self.fail(
                    NamedErrorKind::Shape,
                    "an integer beyond +-(2^53-1) is written as text: {\"$i64\": \"...\"} or \
                     {\"$u64\": \"...\"}",
                )),
            };
        }
        let value: f64 = text
            .parse()
            .map_err(|_| self.broken("a number is not valid JSON"))?;
        if !value.is_finite() {
            return Err(self.fail(
                NamedErrorKind::Shape,
                "a number is beyond the range of a 64-bit float",
            ));
        }
        Ok(if value.fract() == 0.0 {
            Json::Whole(value)
        } else {
            Json::Fraction(value)
        })
    }

    fn word(&mut self, word: &str) -> bool {
        let found = self.bytes[self.at..].starts_with(word.as_bytes());
        if found {
            self.at += word.len();
        }
        found
    }

    fn peek(&mut self) -> Option<u8> {
        while matches!(self.bytes.get(self.at), Some(b' ' | b'\n' | b'\r' | b'\t')) {
            self.at += 1;
        }
        self.bytes.get(self.at).copied()
    }

    fn eat(&mut self, byte: u8) -> bool {
        let found = self.peek() == Some(byte);
        if found {
            self.at += 1;
        }
        found
    }

    fn count(&mut self) -> Result<(), NamedError> {
        self.values += 1;
        if self.values > MAX_REQUEST_VALUES {
            return Err(self.fail(
                NamedErrorKind::Limit,
                format!("a named request or reply holds at most {MAX_REQUEST_VALUES} values"),
            ));
        }
        Ok(())
    }

    /// Refuse an object that names a member twice; it is no longer open.
    fn refuse_repeated(&self, entries: &[(String, Json)]) -> Result<(), NamedError> {
        let names = || entries.iter().map(|(name, _)| name.as_str());
        let repeated = if entries.len() <= SMALL_OBJECT {
            names()
                .enumerate()
                .find(|(index, name)| names().take(*index).any(|earlier| earlier == *name))
                .map(|(_, name)| name)
        } else {
            // Not seeded (ruling RU8): bounded by the text and by the number of
            // values, which are counted before a member is kept.
            let mut seen = TFxSet::default();
            names().find(|name| !seen.insert(*name))
        };
        match repeated {
            None => Ok(()),
            Some(name) => {
                let mut path = self.path();
                push_key(&mut path, name);
                Err(NamedError::new(
                    NamedErrorKind::Shape,
                    path,
                    "the member is given twice",
                ))
            }
        }
    }

    fn broken(&self, message: &str) -> NamedError {
        self.fail(
            NamedErrorKind::Json,
            format!("not JSON at byte {}: {message}", self.at),
        )
    }

    fn fail(&self, kind: NamedErrorKind, message: impl Into<String>) -> NamedError {
        NamedError::new(kind, self.path(), message)
    }

    /// The path to the value being read.
    fn path(&self) -> String {
        let mut path = String::from("$");
        for open in &self.open {
            match open {
                Open::Array(items) => push_index(&mut path, items.len()),
                Open::Object { key, .. } => push_key(&mut path, key),
            }
        }
        path
    }
}
