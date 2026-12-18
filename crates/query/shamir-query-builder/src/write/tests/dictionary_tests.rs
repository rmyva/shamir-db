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
}

#[test]
fn touch_rejects_duplicate_id_and_zero() {
    let mut dict = LocalFieldDictionary::new();
    dict.touch("a", fid(2)).unwrap();
    assert_eq!(
        dict.touch("b", fid(2)).unwrap_err(),
        DictError::DuplicateId(2)
    );
    assert_eq!(
        dict.touch("c", FieldId::new(0).unwrap()).unwrap_err(),
        DictError::InvalidFieldId(0)
    );
}

#[test]
fn rename_moves_the_reverse_binding() {
    let mut dict = LocalFieldDictionary::new();
    dict.refresh([("old", fid(3))]).unwrap();
    dict.refresh([("new", fid(3))]).unwrap();
    assert_eq!(dict.len(), 1);
    assert_eq!(dict.name(fid(3)), Some("new"));
    assert_eq!(dict.reverse().name(fid(3)), Some("new"));
    assert_eq!(dict.reverse().field("new"), Some(fid(3)));
    assert_eq!(dict.reverse().field("old"), None);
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

    assert_eq!(
        FieldNames::from_pairs([(fid(0), "zero")]).unwrap_err(),
        DictError::InvalidFieldId(0)
    );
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
