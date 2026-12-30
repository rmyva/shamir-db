//! Which Rust member a value on the wire arrived in. The bytes carry numbers
//! only, the `Debug` text of the decoded value has the names.

use rmpv::Value;

/// The names around the first difference of two `Debug` texts: the members
/// and the types or variants it stands in, the outermost first.
pub(in super::super) fn names_at_difference(left: &str, right: &str) -> Vec<String> {
    let same = left.bytes().zip(right.bytes()).take_while(|(a, b)| a == b);
    let end = same.count();
    let mut open: Vec<Vec<String>> = vec![Vec::new()];
    let mut word = String::new();
    let mut quoted = false;
    let mut characters = left.char_indices().peekable();
    while let Some((at, character)) = characters.next() {
        if at >= end {
            break;
        }
        if quoted {
            match character {
                '\\' => drop(characters.next()),
                '"' => quoted = false,
                _ => {}
            }
            continue;
        }
        let level = open.len() - 1;
        match character {
            '"' => quoted = true,
            '(' | '[' | '{' => {
                open[level].push(std::mem::take(&mut word));
                open.push(Vec::new());
            }
            ')' | ']' | '}' => {
                open.pop();
                if open.is_empty() {
                    open.push(Vec::new());
                }
                word.clear();
            }
            ',' => {
                open[level].clear();
                word.clear();
            }
            ':' => open[level].push(std::mem::take(&mut word)),
            ' ' => {}
            _ => word.push(character),
        }
    }
    if let Some(level) = open.last_mut() {
        level.push(word);
    }
    let names = open.into_iter().flatten();
    names.filter(|name| !name.is_empty()).collect()
}

/// Whether `name` stands in the text as a word of its own.
pub(in super::super) fn has_word(text: &str, name: &str) -> bool {
    let part = |character: char| character.is_alphanumeric() || character == '_';
    text.split(|character| !part(character))
        .any(|word| word == name)
}

/// Values of the same wire type that differ from `value` in one scalar, the
/// likeliest ones first.
pub(in super::super) fn variations(value: &Value) -> Vec<Value> {
    match value {
        Value::Boolean(own) => vec![Value::Boolean(!own)],
        Value::Integer(own) => {
            let own = i128::from(own.as_i64().unwrap_or_default())
                .max(i128::from(own.as_u64().unwrap_or_default()));
            let near = [own + 1, own - 1].into_iter();
            near.filter_map(|near| u64::try_from(near).ok().map(Value::from))
                .collect()
        }
        Value::F32(own) => vec![Value::F32(own + 1.0)],
        Value::F64(own) => vec![Value::F64(own + 1.0)],
        Value::String(_) => ["t", "8", "1111111111111112"].map(Value::from).into(),
        Value::Binary(own) => {
            let mut other = own.clone();
            other.iter_mut().rev().take(1).for_each(|byte| *byte ^= 2);
            vec![Value::Binary(other)]
        }
        Value::Array(items) => each(items, Value::Array),
        Value::Map(entries) => {
            let values: Vec<Value> = entries.iter().map(|(_, value)| value.clone()).collect();
            let keys = entries.iter().map(|(key, _)| key.clone());
            let keys: Vec<Value> = keys.collect();
            each(&values, |values| {
                Value::Map(keys.iter().cloned().zip(values).collect())
            })
        }
        Value::Nil | Value::Ext(..) => Vec::new(),
    }
}

fn each(items: &[Value], join: impl Fn(Vec<Value>) -> Value) -> Vec<Value> {
    let mut out = Vec::new();
    for (index, item) in items.iter().enumerate() {
        for other in variations(item) {
            let mut items = items.to_vec();
            items[index] = other;
            out.push(join(items));
        }
    }
    out
}
