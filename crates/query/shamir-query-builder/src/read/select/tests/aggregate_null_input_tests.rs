//! Wire-contract tests: raw JSON is intentional because presence is the subject.

use shamir_query_types::read::{FieldId, SelectItem};

use crate::dict::{DictError, FieldResolver};
use crate::{select, val};

/// Deterministic test dictionary (FNV-1a spelling → stable nonzero id).
#[derive(Debug, Clone, Copy, Default)]
struct TestDict;

fn fid(name: &str) -> FieldId {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in name.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    FieldId::new(hash).expect("FNV-1a hash must be nonzero")
}

impl FieldResolver for TestDict {
    fn field(&self, name: &str) -> Result<FieldId, DictError> {
        Ok(fid(name))
    }
}

fn s() -> &'static dyn FieldResolver {
    &TestDict
}

/// Red before the fix: both aggregate variants lose explicit NULL on decode.
#[test]
fn builders_preserve_absent_null_and_expression_inputs_on_both_wires() {
    // FK1: the named JSON/msgpack wire surface is removed; presence of
    // `input` (absent vs explicit null vs expression) is asserted under the
    // numeric wire codec: each form round-trips and the three stay distinct.
    for (absent, null, expression) in [
        (
            select::count(s(), "v", 0).expect("field resolved"),
            select::count_of(val::null(), 0),
            select::count_of(val::col(s(), "v").expect("field resolved"), 0),
        ),
        (
            select::agg_fn(s(), "median", "v", 0).expect("field resolved"),
            select::agg_fn_of("median", val::null(), 0),
            select::agg_fn_of("median", val::col(s(), "v").expect("field resolved"), 0),
        ),
    ] {
        for item in [absent.clone(), null.clone(), expression.clone()] {
            let bytes = shamir_query_types::wire::codec::wire_encode(&item).unwrap();
            let decoded: SelectItem = shamir_query_types::wire::codec::wire_decode(&bytes).unwrap();
            assert_eq!(decoded, item);
            let again = shamir_query_types::wire::codec::wire_encode(&decoded).unwrap();
            assert_eq!(again, bytes, "re-encode must be stable");
        }
        assert_ne!(
            shamir_query_types::wire::codec::wire_encode(&absent).unwrap(),
            shamir_query_types::wire::codec::wire_encode(&null).unwrap(),
            "absent input must not encode like explicit null"
        );
        assert_ne!(
            shamir_query_types::wire::codec::wire_encode(&null).unwrap(),
            shamir_query_types::wire::codec::wire_encode(&expression).unwrap(),
            "explicit null must not encode like an expression input"
        );
    }
}
