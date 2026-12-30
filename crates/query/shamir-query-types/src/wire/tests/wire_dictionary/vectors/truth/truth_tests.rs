//! The dictionary against the codecs (#2832). Every value here is made from
//! the dictionary alone, goes through the codec and must come back byte for
//! byte under the same names; what the vectors carry must be what the
//! dictionary describes. A wrong number, wire type or optional member of any
//! codec, handwritten ones included, fails with its name.

use rmpv::Value;
use serde_bytes::ByteBuf;
use shamir_collections::{TMap, TSet};
use shamir_types::types::value::QueryValue;

use super::codec::checks::{
    retired_numbers_in_use, unfit_vectors, wrong_extension_places, wrong_optional_members,
    wrong_places,
};
use super::shape::dictionary::{Dictionary, Entry, Fact};
use super::shape::fit::Reader;
use crate::batch::{BatchRequest, BatchResponse, InternerDelta};
use crate::read::query_result::QueryResultValue;
use crate::read::QueryRecord;
use crate::wire::codec::wire_encode;
use crate::write::InsertedRecord;

/// A mistake: the type, the place that has to be reported, and how to make it.
type Mistake = (&'static str, &'static str, fn(&mut Entry));

#[track_caller]
fn assert_none(what: &str, wrong: &[String]) {
    assert!(wrong.is_empty(), "{what}:\n{}", wrong.join("\n"));
}

#[test]
fn every_place_of_the_dictionary_is_what_its_codec_reads_and_writes() {
    let wrong = wrong_places(&Dictionary::load());
    assert_none("the codecs do not agree with the dictionary", &wrong);
}

#[test]
fn a_member_may_be_missing_exactly_where_the_dictionary_says() {
    let wrong = wrong_optional_members(&Dictionary::load());
    assert_none("wrong `default` facts", &wrong);
}

#[test]
fn document_extensions_are_taken_exactly_where_the_dictionary_says() {
    let wrong = wrong_extension_places(&Dictionary::load());
    assert_none("wrong `only_in` places", &wrong);
}

#[test]
fn a_retired_number_is_refused() {
    let wrong = retired_numbers_in_use(&Dictionary::load());
    assert_none("retired numbers in use", &wrong);
}

#[test]
fn the_vectors_are_what_the_dictionary_describes() {
    let wrong = unfit_vectors(&Dictionary::load());
    assert_none("vectors outside the dictionary", &wrong);
}

/// The forms no decoder can tell apart (`QueryValue` reads a decimal as its
/// text) are written from the typed value.
#[test]
fn values_without_a_marker_of_their_own_are_written_as_described() {
    let dictionary = Dictionary::load();
    let reader = Reader {
        dictionary: &dictionary,
    };
    let mut set = TSet::default();
    set.insert(QueryValue::Int(1));
    for (variant, value) in [
        ("Dec", QueryValue::Dec("1.5".parse().expect("a decimal"))),
        ("Big", QueryValue::Big("15".parse().expect("an integer"))),
        ("Set", QueryValue::Set(set)),
    ] {
        let text = &dictionary.entry("QueryValue").wire_shape.bare[variant];
        let bytes = wire_encode(&value).expect(variant);
        reader.read_as(text, &bytes).expect(variant);
    }
}

#[test]
fn what_is_never_on_the_wire_is_refused_by_the_encoder() {
    let row = InsertedRecord {
        id: None,
        fields: QueryValue::Null,
    };
    let refused = [
        ("InsertedRecord", wire_encode(&row)),
        (
            "QueryRecord::Direct",
            wire_encode(&QueryRecord::Direct(QueryValue::Null)),
        ),
        (
            "QueryRecord::Inserted",
            wire_encode(&QueryRecord::Inserted(row)),
        ),
        (
            "QueryRecord::IdBytes",
            wire_encode(&QueryRecord::IdBytes(ByteBuf::new())),
        ),
        (
            "QueryResultValue::Unresolved",
            wire_encode(&QueryResultValue::Unresolved(Value::Nil)),
        ),
        (
            "QueryResultValue::UnresolvedRaw",
            wire_encode(&QueryResultValue::UnresolvedRaw(vec![0xc0])),
        ),
    ];
    let dictionary = Dictionary::load();
    let mut listed = Vec::new();
    for (name, entry) in &dictionary.types {
        listed.extend(dictionary.is_never(name).then(|| name.clone()));
        let separator = if entry.kind == "enum" { "::" } else { "." };
        let own = entry.wire_shape.never.iter();
        listed.extend(own.map(|own| format!("{name}{separator}{own}")));
    }
    // Members of the Rust types only: setting them changes no byte.
    let local = [
        "BatchRequest.interner_epochs",
        "BatchRequest.name",
        "BatchResponse.interner_delta",
    ];
    assert_eq!(listed[..local.len()], local);
    listed.drain(..local.len());
    let names: Vec<&str> = refused.iter().map(|(name, _)| *name).collect();
    assert_eq!(listed, names);
    for (name, written) in refused {
        assert!(written.is_err(), "{name} was written as {written:?}");
    }

    let mut epochs = TMap::default();
    epochs.insert("main".to_owned(), 7);
    let request = BatchRequest::default();
    let named = request.clone().with_name(Some("debug".to_owned()));
    let named = named.with_interner_epochs(epochs);
    let write = |request: &BatchRequest| wire_encode(request).expect("a request is written");
    assert_eq!(write(&named), write(&request));

    let mut delta = TMap::default();
    delta.insert(
        "main".to_owned(),
        InternerDelta {
            epoch: 1,
            entries: Vec::new(),
        },
    );
    let response = BatchResponse::default();
    let with_delta = response.clone().with_interner_delta(delta);
    let write = |response: &BatchResponse| wire_encode(response).expect("a reply is written");
    assert_eq!(write(&with_delta), write(&response));
}

/// Former mistakes of the dictionary, put back, are reported at their place.
#[test]
fn a_wrong_description_of_a_handwritten_codec_is_reported() {
    let spoiled: [Mistake; 8] = [
        ("GroupBy", "GroupBy.", |by| by.fields.truncate(2)),
        ("NavStep", "NavStep::All", |step| {
            step.variants[2].id = Some(3);
            step.variants[3].id = Some(2);
        }),
        ("BatchRequest", "BatchRequest.id", |request| {
            request.fields[0].ty = "String".to_owned();
        }),
        ("SelectExpr", "SelectExpr::Field.path", |expression| {
            expression.variants[4].fields[0].ty = "Vec<String>".to_owned();
        }),
        (
            "ChangesSinceRecordChange",
            "ChangesSinceRecordChange.value",
            |change| {
                change.fields[3].wire_shape.written_as = Some("Option<bin>".to_owned());
            },
        ),
        (
            "DurabilityOverride",
            "DurabilityOverride.wal_retention_max_bytes",
            |durability| {
                durability.fields[1].wire_shape.written_as = Some("Option<u64>".to_owned());
            },
        ),
        ("QueryRecord", "QueryRecord::Full.value", |record| {
            record.variants[0].fields[0].wire_shape.written_as = None;
        }),
        (
            "DbResponse",
            "DbResponse::AsOfVisibilityTimeout.visible_through",
            |response| {
                let members = &mut response.variants[2].fields;
                members[2].id = Some(3);
                members[3].id = Some(2);
            },
        ),
    ];
    for (name, place, spoil) in spoiled {
        let wrong = wrong_places(&with(name, spoil));
        assert!(
            wrong.iter().any(|error| error.starts_with(place)),
            "{place} was not reported: {wrong:?}"
        );
    }
}

#[test]
fn an_invented_default_and_a_forgotten_extension_place_are_reported() {
    let wrong = wrong_optional_members(&with("OrderByItem", |item| {
        item.fields[1].serde.push(Fact {
            name: "default".to_owned(),
            value: None,
        });
    }));
    assert_eq!(wrong.len(), 1, "{wrong:?}");
    assert!(wrong[0].starts_with("OrderByItem.direction"), "{wrong:?}");

    let wrong = wrong_extension_places(&with("DVal", |value| {
        let places = value.wire_shape.only_in.get_mut("ReflectiveKey");
        places.expect("the places of a field reference").clear();
    }));
    assert_eq!(wrong.len(), 4, "{wrong:?}");
}

fn with(name: &str, spoil: fn(&mut Entry)) -> Dictionary {
    let mut dictionary = Dictionary::load();
    let entry = dictionary.types.get_mut(name);
    spoil(entry.unwrap_or_else(|| panic!("the dictionary has no type {name}")));
    dictionary
}
