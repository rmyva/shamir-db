//! The number grammar of JSON.

/// Integers up to this size, of either sign, every JSON reader keeps exactly.
pub(crate) const MAX_SAFE_INTEGER: i64 = (1 << 53) - 1;

/// How a text reads as a JSON number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum NumberForm {
    Integer,
    /// With a fraction or an exponent.
    Float,
}

/// The form of `text`, or `None` when it is not a JSON number.
pub(super) fn number_form(text: &str) -> Option<NumberForm> {
    let unsigned = text.strip_prefix('-').unwrap_or(text);
    let (mantissa, exponent) = match unsigned.split_once(['e', 'E']) {
        Some((mantissa, exponent)) => (mantissa, Some(exponent)),
        None => (unsigned, None),
    };
    let (whole, fraction) = match mantissa.split_once('.') {
        Some((whole, fraction)) => (whole, Some(fraction)),
        None => (mantissa, None),
    };
    let leading_zero = whole.len() > 1 && whole.starts_with('0');
    let exponent_digits = exponent.map(|text| text.strip_prefix(['+', '-']).unwrap_or(text));
    if !digits(whole)
        || leading_zero
        || fraction.is_some_and(|text| !digits(text))
        || exponent_digits.is_some_and(|text| !digits(text))
    {
        return None;
    }
    Some(if fraction.is_none() && exponent.is_none() {
        NumberForm::Integer
    } else {
        NumberForm::Float
    })
}

fn digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
}
