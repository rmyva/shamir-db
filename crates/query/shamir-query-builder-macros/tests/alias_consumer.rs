//! Hygiene test: the builder facade works under a renamed dependency (`qb`).
//!
//! FK1: `filter!` / `q!` take `scope; body`; textual field spellings lower
//! through a deterministic test dictionary (FNV-1a → stable nonzero id).

use qb::shamir_query_types::read::{FieldId, IdPath};
use qb::{filter, query::Query, select};
use std::rc::Rc;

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

impl qb::dict::FieldResolver for TestDict {
    fn field(&self, name: &str) -> Result<FieldId, qb::dict::DictError> {
        Ok(fid(name))
    }
}

fn sc() -> Rc<dyn qb::dict::FieldResolver> {
    Rc::new(TestDict)
}

fn ip(names: &[&str]) -> IdPath {
    IdPath::new(names.iter().map(|n| fid(n)).collect()).expect("nonempty path")
}

#[test]
fn renamed_dependency_expands_filter_and_repo_query() {
    let actual = qb::filter!(sc(); profile.age >= 18 && status == "active")
        .expect("fields resolve in test scope");
    let expected = filter::and([
        filter::gte(sc().as_ref(), ["profile", "age"], 18).expect("field resolves"),
        filter::eq(sc().as_ref(), "status", "active").expect("field resolves"),
    ]);
    assert_eq!(actual, expected);

    let actual = qb::q!(sc();
        from archive.users where profile.age >= 18 select profile.age as years
    )
    .expect("fields resolve in test scope");
    let expected = Query::with_repo("archive", "users")
        .with_scope(Rc::clone(&sc()))
        .where_(filter::gte(sc().as_ref(), ["profile", "age"], 18).expect("field resolves"))
        .select([select::field(sc().as_ref(), ["profile", "age"]).expect("field resolves")])
        .build()
        .expect("fields resolve in test scope");
    assert_eq!(actual, expected);
    // Dotted paths lower to numeric ids through the scope.
    assert!(matches!(
        actual.r#where,
        Some(qb::shamir_query_types::filter::Filter::Gte { field, .. })
            if field == qb::shamir_query_types::read::FieldTarget::Source(ip(&["profile", "age"]))
    ));
}
