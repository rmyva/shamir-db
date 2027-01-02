use std::str;

use shamir_query_named::{NamedErrorKind, NamedReply, NamedReplyError, Outcome, QueryValue};

/// `NamedReply::parse`: no panic; an accepted reply renders again to an equal
/// one; "not applied" is read only where the text says so.
pub fn check(data: &[u8]) -> bool {
    let Ok(text) = str::from_utf8(data) else {
        return false;
    };
    match NamedReply::parse(text) {
        Ok(reply) => {
            renders_again(&reply);
            true
        }
        Err(NamedReplyError::Refused(refusal)) => {
            if refusal.retryable {
                assert_eq!(refusal.outcome, Outcome::NotApplied, "{text}");
            }
            if refusal.outcome == Outcome::NotApplied {
                let told = refusal.reply.get("outcome").and_then(QueryValue::as_str);
                assert_eq!(told, Some("not_applied"), "{text}");
                // Spelled out, unless an escape hides it.
                let word = b"not_applied";
                assert!(
                    data.windows(word.len()).any(|part| part == word) || data.contains(&b'\\'),
                    "{text}"
                );
            }
            true
        }
        Err(error) => {
            assert_eq!(error.outcome(), Outcome::Unknown, "{text}");
            assert!(!error.is_retryable(), "{text}");
            if let NamedReplyError::Unreadable(error) = &error {
                assert!(error.path.starts_with('$'), "no place: {error}");
                assert_ne!(error.kind, NamedErrorKind::Internal, "{error}");
            }
            false
        }
    }
}

fn renders_again(reply: &NamedReply) {
    let text = reply.rewritten().expect("an accepted reply renders");
    match NamedReply::parse(&text) {
        Ok(again) => assert_eq!(&again, reply, "{text}"),
        // Tags and `$map` add levels and values.
        Err(NamedReplyError::Unreadable(error)) if error.kind == NamedErrorKind::Limit => {}
        Err(error) => panic!("a rendered reply is refused: {error}\n{text}"),
    }
}
