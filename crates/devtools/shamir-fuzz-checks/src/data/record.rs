use num_bigint::BigInt;
use shamir_types::core::interner::InternerKey;
use shamir_types::record_view::{RecordValue, RecordView, MAX_MSGPACK_DEPTH};
use shamir_types::types::common::{new_map_wc, TMap};
use shamir_types::types::value::InnerValue;

/// The tree a view value stands for; `None` if the view cannot walk all of it.
fn materialize(value: RecordValue<'_>) -> Option<InnerValue> {
    Some(match value {
        RecordValue::Null => InnerValue::Null,
        RecordValue::Bool(b) => InnerValue::Bool(b),
        RecordValue::Int(i) => InnerValue::Int(i),
        RecordValue::Big(u) => InnerValue::Big(BigInt::from(u)),
        RecordValue::F64(f) => InnerValue::F64(f),
        RecordValue::Str(s) => InnerValue::Str(s.into_owned()),
        RecordValue::Bin(b) => InnerValue::Bin(b.to_vec()),
        RecordValue::Arr(seq) => {
            let items: Vec<InnerValue> = seq.iter().map(materialize).collect::<Option<_>>()?;
            if items.len() != seq.len() {
                return None;
            }
            InnerValue::List(items)
        }
        RecordValue::Map(view) => InnerValue::Map(view_map(&view)?),
    })
}

fn view_map(view: &RecordView<'_>) -> Option<TMap<InternerKey, InnerValue>> {
    let mut map = new_map_wc(0);
    let mut entries = 0usize;
    for (key, value) in view.fields() {
        map.insert(key, materialize(value)?);
        entries += 1;
    }
    (entries == view.len()).then_some(map)
}

/// Containers nested in each other, the value itself included.
fn depth(value: &InnerValue) -> usize {
    match value {
        InnerValue::List(items) => 1 + items.iter().map(depth).max().unwrap_or(0),
        InnerValue::Map(map) => 1 + map.values().map(depth).max().unwrap_or(0),
        _ => 0,
    }
}

/// `RecordView` gives the values the full decoder gives.
pub fn check(data: &[u8]) -> bool {
    // Every accessor runs on arbitrary bytes: none may panic.
    if let Ok(view) = RecordView::new(data) {
        let _ = view_map(&view);
        let _ = view.index();
        for (key, _) in view.fields() {
            let _ = view.get(key.clone());
            let _ = view.get_str(key.clone());
            let _ = view.match_str_eq(key.clone(), b"x");
            let _ = view.get_path(&[key.clone(), key]);
        }
    }

    let Ok(InnerValue::Map(full)) = InnerValue::from_bytes(data) else {
        return false;
    };
    let tree = InnerValue::Map(full.clone());
    // Deeper than this the view refuses by design and the decoder does not.
    if depth(&tree) >= MAX_MSGPACK_DEPTH {
        return true;
    }

    let stored = tree.to_bytes().expect("a decoded record encodes");
    assert_eq!(
        InnerValue::from_bytes(&stored).expect("an encoded record decodes"),
        tree
    );
    let view = RecordView::new(&stored).expect("the view reads a stored record");
    assert_eq!(
        view_map(&view).as_ref(),
        Some(&full),
        "view and tree differ"
    );
    for (key, value) in &full {
        let found = view.get(key.clone()).and_then(materialize);
        assert_eq!(found.as_ref(), Some(value), "view lookup differs");
    }

    // Other encodings of the same map: compared when the view can walk them.
    let original = RecordView::new(data).expect("the view reads any map header");
    if let Some(seen) = view_map(&original) {
        assert_eq!(seen, full, "view and tree differ on the input bytes");
    }
    true
}
