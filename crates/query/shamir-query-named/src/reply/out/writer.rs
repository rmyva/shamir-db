//! JSON text of a bounded size.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;

use super::float::{float_text, FloatText};
use super::user_map::UserMap;
use crate::json::{tag_name, Place, MAX_SAFE_INTEGER};
use crate::reply::bytes::Token;
use crate::{NamedError, NamedErrorKind};

/// Writes values one after another and puts the commas. The pass that only
/// collects the ids of a reply writes nothing.
#[derive(Debug)]
pub(crate) struct Writer {
    text: Vec<u8>,
    limit: usize,
    silent: bool,
    /// The next value or key follows another one.
    comma: bool,
}

impl Writer {
    pub(crate) fn silent() -> Self {
        Self {
            silent: true,
            ..Self::bounded(0)
        }
    }

    pub(crate) fn bounded(limit: usize) -> Self {
        Self {
            text: Vec::new(),
            limit,
            silent: false,
            comma: false,
        }
    }

    pub(crate) fn into_text(self) -> Vec<u8> {
        self.text
    }

    pub(crate) fn null(&mut self, at: &Place<'_>) -> Result<(), NamedError> {
        self.value("null", at)
    }

    pub(crate) fn boolean(&mut self, value: bool, at: &Place<'_>) -> Result<(), NamedError> {
        self.value(if value { "true" } else { "false" }, at)
    }

    pub(crate) fn signed(&mut self, value: i64, at: &Place<'_>) -> Result<(), NamedError> {
        let text = value.to_string();
        if value.unsigned_abs() <= MAX_SAFE_INTEGER.unsigned_abs() {
            self.value(&text, at)
        } else {
            self.tagged(tag_name::I64, &text, at)
        }
    }

    pub(crate) fn unsigned(&mut self, value: u64, at: &Place<'_>) -> Result<(), NamedError> {
        match i64::try_from(value) {
            Ok(value) => self.signed(value, at),
            Err(_) => self.tagged(tag_name::U64, &value.to_string(), at),
        }
    }

    pub(crate) fn float(&mut self, value: f64, at: &Place<'_>) -> Result<(), NamedError> {
        match float_text(value) {
            FloatText::Number(text) => self.value(&text, at),
            FloatText::Tagged(text) => self.tagged(tag_name::F64, &text, at),
        }
    }

    pub(crate) fn text(&mut self, text: &str, at: &Place<'_>) -> Result<(), NamedError> {
        self.separate(at)?;
        self.quoted(text, at)?;
        self.comma = true;
        Ok(())
    }

    pub(crate) fn bytes(&mut self, bytes: &[u8], at: &Place<'_>) -> Result<(), NamedError> {
        if self.silent {
            return Ok(());
        }
        self.room(bytes.len(), at)?;
        self.tagged(tag_name::BIN, &URL_SAFE_NO_PAD.encode(bytes), at)
    }

    /// A value of a record that is no list and no map.
    pub(crate) fn scalar(&mut self, value: &Token<'_>, at: &Place<'_>) -> Result<(), NamedError> {
        match *value {
            Token::Nil => self.null(at),
            Token::Bool(value) => self.boolean(value, at),
            Token::Uint(value) => self.unsigned(value, at),
            Token::Int(value) => self.signed(value, at),
            Token::Float(value) => self.float(value, at),
            Token::Str(text) => self.text(text, at),
            Token::Bin(bytes) => self.bytes(bytes, at),
            Token::Array(_) | Token::Map(_) | Token::Ext(..) => Err(at.refuse(format!(
                "the reply has {} where a value belongs",
                value.kind()
            ))),
        }
    }

    pub(crate) fn open_array(&mut self, at: &Place<'_>) -> Result<(), NamedError> {
        self.open("[", at)
    }

    pub(crate) fn close_array(&mut self, at: &Place<'_>) -> Result<(), NamedError> {
        self.close("]", at)
    }

    pub(crate) fn open_object(&mut self, at: &Place<'_>) -> Result<(), NamedError> {
        self.open("{", at)
    }

    pub(crate) fn close_object(&mut self, at: &Place<'_>) -> Result<(), NamedError> {
        self.close("}", at)
    }

    /// The name of the member whose value comes next.
    pub(crate) fn key(&mut self, name: &str, at: &Place<'_>) -> Result<(), NamedError> {
        self.separate(at)?;
        self.quoted(name, at)?;
        self.push(":", at)
    }

    /// Open an object whose keys are the user's.
    pub(crate) fn open_user_map(&mut self, at: &Place<'_>) -> Result<UserMap, NamedError> {
        self.separate(at)?;
        let start = self.text.len();
        self.push("{", at)?;
        Ok(UserMap::new(start))
    }

    pub(crate) fn user_key(
        &mut self,
        map: &mut UserMap,
        name: &str,
        at: &Place<'_>,
    ) -> Result<(), NamedError> {
        map.add(name);
        self.key(name, at)
    }

    /// Close it, and put it into `$map` if it would read as something else.
    pub(crate) fn close_user_map(
        &mut self,
        map: &UserMap,
        at: &Place<'_>,
    ) -> Result<(), NamedError> {
        self.close_object(at)?;
        if self.silent || !map.is_ambiguous() {
            return Ok(());
        }
        let open = format!("{{\"{}\":", tag_name::MAP);
        self.room(open.len(), at)?;
        let start = map.start();
        self.text.splice(start..start, open.into_bytes());
        self.push("}", at)
    }

    fn tagged(&mut self, tag: &str, text: &str, at: &Place<'_>) -> Result<(), NamedError> {
        self.open_object(at)?;
        self.key(tag, at)?;
        self.text(text, at)?;
        self.close_object(at)
    }

    /// A value that is one word of JSON.
    fn value(&mut self, word: &str, at: &Place<'_>) -> Result<(), NamedError> {
        self.separate(at)?;
        self.push(word, at)?;
        self.comma = true;
        Ok(())
    }

    fn open(&mut self, bracket: &str, at: &Place<'_>) -> Result<(), NamedError> {
        self.separate(at)?;
        self.push(bracket, at)
    }

    fn close(&mut self, bracket: &str, at: &Place<'_>) -> Result<(), NamedError> {
        self.push(bracket, at)?;
        self.comma = true;
        Ok(())
    }

    fn separate(&mut self, at: &Place<'_>) -> Result<(), NamedError> {
        if std::mem::take(&mut self.comma) {
            self.push(",", at)?;
        }
        Ok(())
    }

    fn quoted(&mut self, text: &str, at: &Place<'_>) -> Result<(), NamedError> {
        if self.silent {
            return Ok(());
        }
        self.room(text.len() + 2, at)?;
        // Escapes only make a text longer, so the size is checked again.
        serde_json::to_writer(&mut self.text, text)
            .map_err(|error| at.fail(NamedErrorKind::Internal, error.to_string()))?;
        self.room(0, at)
    }

    fn push(&mut self, part: &str, at: &Place<'_>) -> Result<(), NamedError> {
        if self.silent {
            return Ok(());
        }
        self.room(part.len(), at)?;
        self.text.extend_from_slice(part.as_bytes());
        Ok(())
    }

    /// Whether `more` bytes still fit.
    fn room(&self, more: usize, at: &Place<'_>) -> Result<(), NamedError> {
        if more <= self.limit.saturating_sub(self.text.len()) && self.text.len() <= self.limit {
            return Ok(());
        }
        Err(at.fail(
            NamedErrorKind::Limit,
            format!("the named reply is larger than {} bytes", self.limit),
        ))
    }
}
