use std::borrow::Cow;

use crate::access::escape_resource_diagnostic;
use crate::core::bounded_text::{bounded_text, log_text, LOG_TEXT_BYTES};

#[test]
fn a_text_within_the_bound_stays_as_it_is() {
    for text in ["", "abcd", "\u{5d0}\u{5d1}"] {
        assert!(matches!(bounded_text(text, 4), Cow::Borrowed(same) if same == text));
    }
}

#[test]
fn a_longer_text_keeps_its_beginning_and_says_how_long_it_was() {
    let sign = "...[cut, 100 bytes]";
    assert_eq!(bounded_text(&"x".repeat(100), 24), format!("xxxxx{sign}"));
    // Two bytes to a letter: the cut would be inside of the third one.
    let letters = "\u{5d0}".repeat(50);
    let kept = format!("\u{5d0}\u{5d0}{sign}");
    assert_eq!(bounded_text(&letters, 24), kept);
    // No room for anything but the sign.
    assert_eq!(bounded_text(&letters, 3), sign);
}

#[test]
fn a_log_line_gets_no_more_than_its_bound() {
    assert_eq!(log_text(&7), "\"7\"");
    let whole = "x".repeat(LOG_TEXT_BYTES - 2);
    assert_eq!(log_text(&whole), format!("\"{whole}\""));
    let cut = log_text(&"x".repeat(1_000_000));
    assert_eq!(cut.len(), LOG_TEXT_BYTES);
    assert!(cut.ends_with("x...[cut, 1000000 bytes]\""));
    // Escaped, each of these takes more room than in the request.
    let grown = log_text(&"\n".repeat(LOG_TEXT_BYTES));
    assert!(grown.len() <= LOG_TEXT_BYTES);
    assert!(grown.ends_with("\\n...[cut, 2048 bytes]\""));
}

/// A request cannot write a line or a field of the server.
#[test]
fn a_text_of_a_request_stays_one_quoted_text_in_the_log() {
    let forged = "x' not found\nT INFO server: bound key=\"evil\"\r\x1b[31m\u{9b}";
    let shown = log_text(forged);
    assert_eq!(
        shown,
        r#""x' not found\nT INFO server: bound key=\"evil\"\r\u{1b}[31m\u{9b}""#
    );
    assert!(!shown.chars().any(char::is_control));
}

/// The texts about access name what the request has named.
#[test]
fn a_resource_in_a_diagnostic_is_bounded_and_escaped() {
    let shown = escape_resource_diagnostic(&"\n".repeat(1_000_000));
    assert!(shown.starts_with("\\n\\n"));
    assert!(shown.ends_with("\\n...[cut, 1000000 bytes]"));
    assert!(shown.len() <= 2 * LOG_TEXT_BYTES);
}
