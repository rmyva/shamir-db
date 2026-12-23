//! Dictionary bijection and reverse-view tests (FKD1 lane 1, extension 1).

use shamir_query_types::read::FieldId;

use crate::write::dict::FieldNames;
use crate::write::field_dictionary::{DictError, FieldResolver, LocalFieldDictionary};

fn fid(value: u64) -> FieldId {
    FieldId::new(value).unwrap()
}

#[test]
fn refresh_rejects_duplicate_id_across_spellings() {
    let mut dict = LocalFieldDictionary::new();
    dict.refresh([("a", fid(1))]).unwrap();
    let err = dict.refresh([("b", fid(1))]).unwrap_err();
    assert_eq!(err, DictError::DuplicateId(1));
    // The same pair is idempotent.
    dict.refresh([("a", fid(1))]).unwrap();
    assert_eq!(dict.len(), 1);
    // The reverse direction is fixed too: one spelling cannot move to
    // another ID, and the rejected pair leaves the mapping untouched.
    assert_eq!(
        dict.refresh([("a", fid(2))]).unwrap_err(),
        DictError::ConflictingMapping("a".to_owned())
    );
    assert_eq!(FieldResolver::field(&dict, "a"), Ok(fid(1)));
}

#[test]
fn touch_rejects_duplicate_id_and_zero() {
    let mut dict = LocalFieldDictionary::new();
    dict.touch("a", fid(2)).unwrap();
    assert_eq!(
        dict.touch("b", fid(2)).unwrap_err(),
        DictError::DuplicateId(2)
    );
    // FieldId is nonzero by construction, so zero never reaches touch.
    assert_eq!(FieldId::new(0), None);
}

#[test]
fn rename_is_refused_and_reverse_binding_stays_put() {
    let mut dict = LocalFieldDictionary::new();
    dict.refresh([("old", fid(3))]).unwrap();
    // An ID is one side of the bijection: rebinding it to a new spelling is
    // a conflicting duplicate, never a silent rename.
    assert_eq!(
        dict.refresh([("new", fid(3))]).unwrap_err(),
        DictError::DuplicateId(3)
    );
    assert_eq!(dict.len(), 1);
    assert_eq!(dict.name(fid(3)), Some("old"));
    assert_eq!(dict.reverse().name(fid(3)), Some("old"));
    assert_eq!(dict.reverse().field("old"), Some(fid(3)));
    assert_eq!(dict.reverse().field("new"), None);
}

#[test]
fn reverse_view_round_trips_and_rejects_bad_pairs() {
    let dict = LocalFieldDictionary::from_pairs([("a", fid(1)), ("b", fid(300))]).unwrap();
    let names = dict.reverse();
    assert_eq!(names.len(), 2);
    let collected: Vec<(u64, &str)> = names.pairs().map(|(id, name)| (id.get(), name)).collect();
    assert_eq!(collected, vec![(1, "a"), (300, "b")]);
    assert_eq!(names.name(fid(300)), Some("b"));
    assert_eq!(names.name(fid(9)), None);

    // FieldId is nonzero by construction: zero never reaches the reverse
    // view builder.
    assert_eq!(FieldId::new(0), None);
    assert_eq!(
        FieldNames::from_pairs([(fid(1), "x"), (fid(1), "y")]).unwrap_err(),
        DictError::DuplicateId(1)
    );
}

#[test]
fn forward_lookup_still_refuses_unknown_spelling() {
    let dict = LocalFieldDictionary::from_pairs([("a", fid(1))]).unwrap();
    assert_eq!(
        FieldResolver::field(&dict, "zzz").unwrap_err(),
        DictError::UnknownField("zzz".to_owned())
    );
}
