//! How JSON carries a float.

/// The text of a float and whether it needs the tag `$f64`.
pub(super) enum FloatText {
    /// It has a fraction, so every reader takes the number for a float.
    Number(String),
    /// A whole number would read as an integer, the others are not JSON.
    Tagged(String),
}

/// The smallest whole number JavaScript writes with an exponent.
const EXPONENT_FROM: f64 = 1e21;

/// The text of `value`, that of a tag as JavaScript writes the number.
pub(super) fn float_text(value: f64) -> FloatText {
    if value.is_nan() {
        FloatText::Tagged("NaN".to_owned())
    } else if value.is_infinite() {
        let text = if value > 0.0 { "Infinity" } else { "-Infinity" };
        FloatText::Tagged(text.to_owned())
    } else if value.abs() >= EXPONENT_FROM {
        FloatText::Tagged(format!("{value:e}").replacen('e', "e+", 1))
    } else if value.fract() == 0.0 {
        FloatText::Tagged(value.to_string())
    } else if value.abs() < 1e-5 {
        // Written out, a small number would need up to 300 zeros.
        FloatText::Number(format!("{value:e}"))
    } else {
        FloatText::Number(value.to_string())
    }
}
