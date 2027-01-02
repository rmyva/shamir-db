//! An accepted reply written back as named text, for the fuzz of its reader.

use shamir_types::types::value::QueryValue;

use crate::json::{tag_name, Place};
use crate::reply::Writer;
use crate::NamedError;

pub(super) fn rewrite(value: &QueryValue) -> Result<String, NamedError> {
    let mut out = Writer::bounded(usize::MAX);
    write(value, &mut out, &Place::ROOT)?;
    // The writer writes whole texts only.
    Ok(String::from_utf8_lossy(&out.into_text()).into_owned())
}

fn write(value: &QueryValue, out: &mut Writer, at: &Place<'_>) -> Result<(), NamedError> {
    match value {
        QueryValue::Null => out.null(at),
        QueryValue::Bool(value) => out.boolean(*value, at),
        QueryValue::Int(value) => out.signed(*value, at),
        // The reader makes one of a `u64` only.
        QueryValue::Big(value) => match value.to_string().parse() {
            Ok(value) => out.unsigned(value, at),
            Err(_) => tagged(tag_name::BIG, &value.to_string(), out, at),
        },
        QueryValue::Dec(value) => tagged(tag_name::DEC, &value.to_string(), out, at),
        QueryValue::F64(value) => out.float(*value, at),
        QueryValue::Str(text) => out.text(text, at),
        QueryValue::Bin(bytes) => out.bytes(bytes, at),
        QueryValue::List(items) => {
            out.open_array(at)?;
            for item in items {
                write(item, out, at)?;
            }
            out.close_array(at)
        }
        QueryValue::Set(items) => {
            out.open_object(at)?;
            out.key(tag_name::SET, at)?;
            out.open_array(at)?;
            for item in items {
                write(item, out, at)?;
            }
            out.close_array(at)?;
            out.close_object(at)
        }
        QueryValue::Map(members) => {
            let mut map = out.open_user_map(at)?;
            for (name, value) in members {
                out.user_key(&mut map, name, at)?;
                write(value, out, at)?;
            }
            out.close_user_map(&map, at)
        }
    }
}

fn tagged(tag: &str, text: &str, out: &mut Writer, at: &Place<'_>) -> Result<(), NamedError> {
    out.open_object(at)?;
    out.key(tag, at)?;
    out.text(text, at)?;
    out.close_object(at)
}
