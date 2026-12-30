//! Public request API smoke tests.

use crate::{encode, parse, Names};

#[test]
fn ping_is_numeric_root_unit_id_zero() {
    let request = parse(br#"{"op":"ping"}"#).expect("parse ping");
    assert_eq!(
        encode(&request, &Names::default()).expect("encode ping"),
        [0]
    );
}
