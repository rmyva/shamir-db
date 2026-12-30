//! The bound of a text that comes from a request and goes into a log or an
//! audit record: a request may be as long as a frame.

use std::borrow::Cow;
use std::fmt::Display;

/// Most bytes of one such text in a log line.
pub const LOG_TEXT_BYTES: usize = 2048;

/// `text`, or its beginning when it is longer than `max` bytes. A cut text ends
/// with `...[cut, N bytes]`, N being the length of the whole; with this sign it
/// has at most `max` bytes, unless the sign alone is longer.
pub fn bounded_text(text: &str, max: usize) -> Cow<'_, str> {
    if text.len() <= max {
        return Cow::Borrowed(text);
    }
    let sign = format!("...[cut, {} bytes]", text.len());
    let mut end = max.saturating_sub(sign.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    Cow::Owned(format!("{}{sign}", &text[..end]))
}

/// What a log line prints of `value`: at most [`LOG_TEXT_BYTES`].
pub fn log_text(value: &(impl Display + ?Sized)) -> String {
    let text = value.to_string();
    if text.len() <= LOG_TEXT_BYTES {
        return text;
    }
    bounded_text(&text, LOG_TEXT_BYTES).into_owned()
}
