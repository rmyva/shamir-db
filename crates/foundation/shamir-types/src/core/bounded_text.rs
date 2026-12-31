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

/// What a log line prints of `value`, which may repeat a text of a request: one
/// text in quotation marks, escaped as in the source of a program, of at most
/// [`LOG_TEXT_BYTES`]. So it neither ends the line nor looks like a field of the
/// server. A cut one ends as in [`bounded_text`].
pub fn log_text(value: &(impl Display + ?Sized)) -> String {
    let text = value.to_string();
    if text.len() <= LOG_TEXT_BYTES {
        let whole = format!("{text:?}");
        if whole.len() <= LOG_TEXT_BYTES {
            return whole;
        }
    }
    let sign = format!("...[cut, {} bytes]\"", text.len());
    let room = LOG_TEXT_BYTES - sign.len();
    let mut quoted = String::from("\"");
    for ch in text.chars() {
        let end = quoted.len();
        quoted.extend(ch.escape_debug());
        if quoted.len() > room {
            quoted.truncate(end);
            break;
        }
    }
    quoted + &sign
}
