//! Values JSON cannot carry exactly: an object with one key, a tag.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;

use super::number::{number_form, NumberForm};
use super::{clip, Json, Members, Place};
use crate::NamedError;

/// The tags, for the reader below and for the writer of the replies.
pub(crate) mod name {
    pub(crate) const I64: &str = "$i64";
    pub(crate) const U64: &str = "$u64";
    pub(crate) const BIG: &str = "$big";
    pub(crate) const DEC: &str = "$dec";
    pub(crate) const F64: &str = "$f64";
    pub(crate) const BIN: &str = "$bin";
    pub(crate) const SET: &str = "$set";
    pub(crate) const MAP: &str = "$map";
}

/// What a tagged object stands for.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Tagged<'j> {
    Int(i64),
    /// Above `i64::MAX`.
    Uint(u64),
    /// An integer beyond 64 bits, as its decimal text.
    Big(&'j str),
    /// A decimal, as its text.
    Dec(&'j str),
    Float(f64),
    Bin(Vec<u8>),
    Set,
    /// A user map that would be taken for something else.
    Map(&'j Json),
}

/// The value of a tagged object; `None` when `json` is not one. An object with
/// one unknown key that starts with `$` is left to the caller.
pub(crate) fn tagged<'j>(json: &'j Json, at: &Place<'_>) -> Result<Option<Tagged<'j>>, NamedError> {
    let Some((tag, value)) = json.members().and_then(Members::single) else {
        return Ok(None);
    };
    let takes = |what: &str| at.refuse(format!("{tag} takes {what}, not {}", value.kind()));
    let text = || value.as_str().ok_or_else(|| takes("a text"));
    let tagged = match tag {
        name::I64 => {
            let text = integer(text()?, at)?;
            let value = text.parse().map_err(|_| out_of_range(text, "i64", at))?;
            Tagged::Int(value)
        }
        name::U64 => {
            let text = integer(text()?, at)?;
            let value: u64 = text.parse().map_err(|_| out_of_range(text, "u64", at))?;
            i64::try_from(value).map_or(Tagged::Uint(value), Tagged::Int)
        }
        name::BIG => {
            let text = integer(text()?, at)?;
            match (text.parse(), text.parse()) {
                (Ok(value), _) => Tagged::Int(value),
                (_, Ok(value)) => Tagged::Uint(value),
                _ => Tagged::Big(text),
            }
        }
        name::DEC => Tagged::Dec(decimal(text()?, at)?),
        name::F64 => Tagged::Float(float(text()?, at)?),
        name::BIN => Tagged::Bin(URL_SAFE_NO_PAD.decode(text()?).map_err(|_| {
            at.refuse("$bin takes base64url without padding, in its canonical form")
        })?),
        name::SET => match value {
            Json::Array(_) => Tagged::Set,
            _ => return Err(takes("an array")),
        },
        name::MAP => match value {
            Json::Object(_) => Tagged::Map(value),
            _ => return Err(takes("an object")),
        },
        _ => return Ok(None),
    };
    Ok(Some(tagged))
}

/// An integer in its one decimal form.
fn integer<'j>(text: &'j str, at: &Place<'_>) -> Result<&'j str, NamedError> {
    if number_form(text) == Some(NumberForm::Integer) && text != "-0" {
        Ok(text)
    } else {
        Err(at.refuse(format!("{:?} is not a decimal integer", clip(text))))
    }
}

fn out_of_range(text: &str, name: &str, at: &Place<'_>) -> NamedError {
    at.refuse(format!("{} is out of range for {name}", clip(text)))
}

/// An exact decimal: digits with an optional fraction, no exponent.
fn decimal<'j>(text: &'j str, at: &Place<'_>) -> Result<&'j str, NamedError> {
    if number_form(text).is_some() && !text.contains(['e', 'E']) {
        Ok(text)
    } else {
        Err(at.refuse(format!("{:?} is not a decimal number", clip(text))))
    }
}

fn float(text: &str, at: &Place<'_>) -> Result<f64, NamedError> {
    match text {
        "NaN" => Ok(f64::NAN),
        "Infinity" => Ok(f64::INFINITY),
        "-Infinity" => Ok(f64::NEG_INFINITY),
        _ => number_form(text)
            .and_then(|_| text.parse().ok())
            .filter(|value: &f64| value.is_finite())
            .ok_or_else(|| at.refuse(format!("{:?} is not a 64-bit float", clip(text)))),
    }
}
