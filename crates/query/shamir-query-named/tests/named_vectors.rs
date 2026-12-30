//! Public vector runner. Empty vector lists fail visibly instead of silently passing.

use serde::Deserialize;
use shamir_query_named::{encode, parse, Names};

#[derive(Deserialize)]
struct Fixture {
    vectors: Vec<Vector>,
}
#[derive(Deserialize)]
struct Vector {
    name: String,
    json: String,
    hex: Option<String>,
    refuse: Option<bool>,
}

#[test]
fn named_vectors_json() {
    let fixture: Fixture =
        serde_json::from_str(include_str!("named_vectors.json")).expect("named vectors JSON");
    assert!(
        !fixture.vectors.is_empty(),
        "named_vectors.json has no fixtures (empty suite is not coverage)"
    );
    for vector in fixture.vectors {
        let result = parse(vector.json.as_bytes());
        if vector.refuse.unwrap_or(false) {
            assert!(result.is_err(), "{} should refuse", vector.name);
        } else {
            let request = result.unwrap_or_else(|error| panic!("{} parse: {error}", vector.name));
            let bytes = encode(&request, &Names::default())
                .unwrap_or_else(|error| panic!("{} encode: {error}", vector.name));
            let actual = bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
            assert_eq!(
                Some(actual.as_str()),
                vector.hex.as_deref(),
                "{}",
                vector.name
            );
        }
    }
}
