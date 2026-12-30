//! Bounded, duplicate-aware JSON parsing for the named wire boundary.

use std::cell::RefCell;
use std::rc::Rc;

use serde::de::{DeserializeSeed, MapAccess, SeqAccess, Visitor};
use serde::Deserializer;

use crate::{NamedError, NamedErrorKind};

const MAX_JSON_BYTES: usize = 16 * 1024 * 1024;
const MAX_DEPTH: usize = 256;
const MAX_VALUES: usize = 1 << 21;
const DUPLICATE_MARKER: &str = "duplicate JSON object key";

/// Parse strict JSON after a non-allocating depth and value-count preflight.
pub(crate) fn parse(bytes: &[u8]) -> Result<serde_json::Value, NamedError> {
    if bytes.len() > MAX_JSON_BYTES {
        return Err(NamedError::at(
            NamedErrorKind::Shape,
            "$",
            "named body exceeds the 16 MiB limit",
        ));
    }

    preflight(bytes)?;

    let mut deserializer = serde_json::Deserializer::from_slice(bytes);
    deserializer.disable_recursion_limit();
    let duplicates = Rc::new(RefCell::new(None));
    let root = Rc::new(PathNode::root());
    let parsed = ValueSeed {
        path: root,
        duplicates: Rc::clone(&duplicates),
    }
    .deserialize(&mut deserializer);
    let value = match parsed {
        Ok(value) => value,
        Err(error) => {
            if let Some(path) = duplicates.borrow_mut().take() {
                return Err(NamedError::at(
                    NamedErrorKind::Shape,
                    path,
                    DUPLICATE_MARKER,
                ));
            }
            return Err(json_error(error));
        }
    };
    deserializer.end().map_err(json_error)?;
    Ok(value)
}

fn preflight(bytes: &[u8]) -> Result<(), NamedError> {
    let mut index = 0usize;
    let mut depth = 0usize;
    let mut count = 0usize;

    while index < bytes.len() {
        match bytes[index] {
            b' ' | b'\n' | b'\r' | b'\t' | b',' | b':' => index += 1,
            b'{' | b'[' => {
                bump_count(&mut count)?;
                depth = depth.checked_add(1).ok_or_else(depth_error)?;
                if depth > MAX_DEPTH {
                    return Err(depth_error());
                }
                index += 1;
            }
            b'}' | b']' => {
                depth = depth.saturating_sub(1);
                index += 1;
            }
            b'"' => {
                bump_count(&mut count)?;
                index = skip_string(bytes, index);
            }
            b'-' | b'0'..=b'9' => {
                bump_count(&mut count)?;
                index = skip_atom(bytes, index);
            }
            b't' | b'f' | b'n' => {
                bump_count(&mut count)?;
                index = skip_atom(bytes, index);
            }
            _ => index += 1,
        }
    }
    Ok(())
}

fn skip_string(bytes: &[u8], mut index: usize) -> usize {
    index += 1;
    while index < bytes.len() {
        match bytes[index] {
            b'\\' => index = index.saturating_add(2),
            b'"' => return index + 1,
            _ => index += 1,
        }
    }
    bytes.len()
}

fn skip_atom(bytes: &[u8], mut index: usize) -> usize {
    while index < bytes.len()
        && !matches!(
            bytes[index],
            b' ' | b'\n' | b'\r' | b'\t' | b',' | b']' | b'}'
        )
    {
        index += 1;
    }
    index
}

fn bump_count(count: &mut usize) -> Result<(), NamedError> {
    *count = count.checked_add(1).ok_or_else(count_error)?;
    if *count > MAX_VALUES {
        return Err(count_error());
    }
    Ok(())
}

fn depth_error() -> NamedError {
    NamedError::at(
        NamedErrorKind::Shape,
        "$",
        "named nesting exceeds numeric wire depth",
    )
}

fn count_error() -> NamedError {
    NamedError::at(
        NamedErrorKind::Shape,
        "$",
        "named value count exceeds numeric wire cap",
    )
}

fn json_error(_: serde_json::Error) -> NamedError {
    NamedError::at(NamedErrorKind::Json, "$", "invalid JSON")
}

struct ValueSeed {
    path: Rc<PathNode>,
    duplicates: Rc<RefCell<Option<String>>>,
}

impl<'de> serde::de::DeserializeSeed<'de> for ValueSeed {
    type Value = serde_json::Value;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_any(ValueVisitor {
            path: self.path,
            duplicates: self.duplicates,
        })
    }
}

struct ValueVisitor {
    path: Rc<PathNode>,
    duplicates: Rc<RefCell<Option<String>>>,
}

impl<'de> Visitor<'de> for ValueVisitor {
    type Value = serde_json::Value;

    fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("a JSON value with unique object keys")
    }

    fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
        Ok(serde_json::Value::Null)
    }

    fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
        Ok(serde_json::Value::Null)
    }

    fn visit_bool<E: serde::de::Error>(self, value: bool) -> Result<Self::Value, E> {
        Ok(serde_json::Value::Bool(value))
    }

    fn visit_i64<E: serde::de::Error>(self, value: i64) -> Result<Self::Value, E> {
        Ok(serde_json::Value::Number(value.into()))
    }

    fn visit_u64<E: serde::de::Error>(self, value: u64) -> Result<Self::Value, E> {
        Ok(serde_json::Value::Number(value.into()))
    }

    fn visit_f64<E: serde::de::Error>(self, value: f64) -> Result<Self::Value, E> {
        serde_json::Number::from_f64(value)
            .map(serde_json::Value::Number)
            .ok_or_else(|| E::custom("non-finite JSON number"))
    }

    fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<Self::Value, E> {
        Ok(serde_json::Value::String(value.to_owned()))
    }

    fn visit_borrowed_str<E: serde::de::Error>(self, value: &'de str) -> Result<Self::Value, E> {
        Ok(serde_json::Value::String(value.to_owned()))
    }

    fn visit_string<E: serde::de::Error>(self, value: String) -> Result<Self::Value, E> {
        Ok(serde_json::Value::String(value))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut sequence: A) -> Result<Self::Value, A::Error> {
        let mut values = Vec::new();
        let mut index = 0usize;
        while let Some(value) = sequence.next_element_seed(ValueSeed {
            path: Rc::new(PathNode::index(Rc::clone(&self.path), index)),
            duplicates: Rc::clone(&self.duplicates),
        })? {
            values.push(value);
            index = index
                .checked_add(1)
                .ok_or_else(|| serde::de::Error::custom("JSON array index overflow"))?;
        }
        Ok(serde_json::Value::Array(values))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut values = serde_json::Map::new();
        while let Some(key) = map.next_key::<String>()? {
            if values.contains_key(&key) {
                *self.duplicates.borrow_mut() = Some(self.path.render_key(&key));
                return Err(serde::de::Error::custom(DUPLICATE_MARKER));
            }
            let child_path = Rc::new(PathNode::key(Rc::clone(&self.path), key.clone()));
            let value = map.next_value_seed(ValueSeed {
                path: child_path,
                duplicates: Rc::clone(&self.duplicates),
            })?;
            values.insert(key, value);
        }
        Ok(serde_json::Value::Object(values))
    }
}

enum PathSegment {
    Key(String),
    Index(usize),
}

struct PathNode {
    parent: Option<Rc<PathNode>>,
    segment: Option<PathSegment>,
}

impl PathNode {
    fn root() -> Self {
        Self {
            parent: None,
            segment: None,
        }
    }

    fn key(parent: Rc<Self>, key: String) -> Self {
        Self {
            parent: Some(parent),
            segment: Some(PathSegment::Key(key)),
        }
    }

    fn index(parent: Rc<Self>, index: usize) -> Self {
        Self {
            parent: Some(parent),
            segment: Some(PathSegment::Index(index)),
        }
    }

    fn render_key(&self, key: &str) -> String {
        let mut segments = Vec::new();
        let mut current = Some(self);
        while let Some(node) = current {
            if let Some(segment) = &node.segment {
                segments.push(segment);
            }
            current = node.parent.as_deref();
        }
        segments.reverse();

        let mut path = String::from("$");
        for segment in segments {
            match segment {
                PathSegment::Key(value) => append_key(&mut path, value),
                PathSegment::Index(index) => path.push_str(&format!("[{index}]")),
            }
        }
        append_key(&mut path, key);
        path
    }
}

fn append_key(path: &mut String, key: &str) {
    path.push('[');
    match serde_json::to_string(key) {
        Ok(quoted) => path.push_str(&quoted),
        Err(_) => path.push_str("\"<key>\""),
    }
    path.push(']');
}

#[cfg(test)]
#[path = "strict_tests.rs"]
mod tests;
