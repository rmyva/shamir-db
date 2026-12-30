//! The dictionary against the codecs (#2832). Every value here is made from
//! the dictionary alone, goes through the codec and must come back byte for
//! byte under the same names; what the vectors carry must be what the
//! dictionary describes. A wrong number, wire type, default or optional
//! member of any codec, handwritten ones included, fails with its name.

use rmpv::Value;
use serde_bytes::ByteBuf;
use shamir_collections::{TMap, TSet};
use shamir_types::types::value::QueryValue;

use super::codec::absent::wrong_absent_members;
use super::codec::allowed::wrong_variant_places;
use super::codec::checks::{retired_numbers_in_use, unfit_vectors, wrong_places, UNPROVEN_NAMES};
use super::shape::dictionary::{Dictionary, Entry, Fact, Forms};
use super::shape::fit::Reader;
use super::shape::places::places;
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
fn a_member_that_is_not_there_means_what_the_dictionary_says() {
    let wrong = wrong_absent_members(&Dictionary::load());
    assert_none("wrong defaults, empty values or nil", &wrong);
}

#[test]
fn every_variant_is_taken_exactly_where_the_dictionary_says() {
    let wrong = wrong_variant_places(&Dictionary::load());
    assert_none("wrong `only_in` places", &wrong);
}

#[test]
fn the_members_without_a_proven_name_exist() {
    let dictionary = Dictionary::load();
    let names = dictionary.types.keys();
    let all = names.flat_map(|name| places(&dictionary, name).expect("the places of a type"));
    let all: Vec<String> = all.map(|place| place.name).collect();
    for name in UNPROVEN_NAMES {
        assert!(all.iter().any(|place| place == name), "no member {name}");
    }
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
        ("Set", QueryValue::Set(set)),
    ] {
        let Forms::One(text) = &dictionary.entry("QueryValue").wire_shape.bare[variant] else {
            panic!("{variant} has several forms");
        };
        let bytes = wire_encode(&value).expect(variant);
        reader.read_as(text, &bytes).expect(variant);
    }
}

/// A big integer has two forms: the plain unsigned number where it fits one
/// and is no `Int`, else its text.
#[test]
fn a_big_integer_is_a_number_only_between_the_signed_and_the_unsigned_range() {
    let dictionary = Dictionary::load();
    let reader = Reader {
        dictionary: &dictionary,
    };
    let [number, text] = dictionary.entry("QueryValue").wire_shape.bare["Big"].each() else {
        panic!("a big integer has two forms");
    };
    for (value, form) in [
        ("-9223372036854775809", text),
        ("15", text),
        ("9223372036854775807", text),
        ("9223372036854775808", number),
        ("18446744073709551615", number),
        ("18446744073709551616", text),
    ] {
        let big = QueryValue::Big(value.parse().expect("an integer"));
        let bytes = wire_encode(&big).expect(value);
        reader.read_as(form, &bytes).expect(value);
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
    let spoiled: [Mistake; 12] = [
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
        ("SubscribeGrant", "SubscribeGrant.sub", |grant| {
            grant.fields[2].ty = "Option<String>".to_owned();
        }),
        ("SchemaReceiptDto", "SchemaReceiptDto::", |receipt| {
            receipt.variants[0].id = Some(53);
            receipt.variants[1].id = Some(52);
        }),
        // Two flags, each written only when it is set.
        ("DropDbOp", "DropDbOp.cascade", |op| {
            op.fields[2].id = Some(3);
            op.fields[3].id = Some(2);
        }),
        // The codes of this enum count from 1.
        (
            "SchemaMigrationOperationKind",
            "SchemaMigrationOperationKind::DropTable",
            |kind| {
                let variants = kind.variants.iter_mut();
                variants.for_each(|variant| variant.id = None);
            },
        ),
    ];
    for (name, place, spoil) in spoiled {
        assert_reported(&wrong_places(&with(name, spoil)), place);
    }
}

#[test]
fn a_wrong_description_of_an_absent_member_is_reported() {
    let spoiled: [Mistake; 6] = [
        ("OrderByItem", "OrderByItem.direction", |item| {
            item.fields[1].default_value = Some(0.into());
            item.fields[1].serde.push(Fact {
                name: "default".to_owned(),
                value: None,
            });
        }),
        // Written always, said to be left out, and the other way round.
        ("BatchLimits", "BatchLimits.max_offset", |limits| {
            skipped(&mut limits.fields[9].serde);
        }),
        ("BackupSchedule", "BackupSchedule.window", |schedule| {
            let window = schedule.fields.iter_mut().find(|own| own.name == "window");
            let facts = &mut window.expect("a window").serde;
            facts.retain(|fact| fact.name != "skip_serializing_if");
        }),
        ("BatchLimits", "BatchLimits.max_queries", |limits| {
            limits.fields[0].default_value = Some(51.into());
        }),
        // Nil is a value there, not the absence of one.
        ("SubscriptionRecord", "SubscriptionRecord.value", |record| {
            record.fields[3].wire_shape.written_as = None;
        }),
        ("QueryResult", "QueryResult.value", |result| {
            let value = result.fields.iter_mut().find(|own| own.name == "value");
            value.expect("a value").wire_shape.written_as = None;
        }),
    ];
    for (name, place, spoil) in spoiled {
        assert_reported(&wrong_absent_members(&with(name, spoil)), place);
    }
}

fn skipped(facts: &mut Vec<Fact>) {
    facts.push(Fact {
        name: "skip_serializing_if".to_owned(),
        value: None,
    });
}

#[test]
fn a_wrong_place_of_a_variant_is_reported() {
    let spoiled: [Mistake; 4] = [
        (
            "DVal",
            "DVal::ReflectiveKey at QueryRecord::Full.value",
            |value| {
                let places = value.wire_shape.only_in.get_mut("ReflectiveKey");
                places.expect("the places of a field reference").clear();
            },
        ),
        (
            "NavStep",
            "NavStep::All at FilterValue::Navigation.steps",
            |step| {
                step.wire_shape.only_in.remove("All");
            },
        ),
        (
            "NavStep",
            "NavStep::IndexFromEnd at RefStep.steps",
            |step| {
                let places = step.wire_shape.only_in.get_mut("IndexFromEnd");
                places
                    .expect("the places of an index")
                    .push("RefStep.steps".to_owned());
            },
        ),
        (
            "FieldTarget",
            "FieldTarget::Output: an unknown place",
            |target| {
                let places = target.wire_shape.only_in.get_mut("Output");
                places
                    .expect("the places of an output")
                    .push("Nowhere".to_owned());
            },
        ),
    ];
    for (name, place, spoil) in spoiled {
        assert_reported(&wrong_variant_places(&with(name, spoil)), place);
    }
}

#[test]
fn a_live_number_is_no_retired_one() {
    let wrong = retired_numbers_in_use(&with("GroupBy", |by| {
        by.fields.pop();
        by.reserved.push(2);
    }));
    assert_reported(&wrong, "GroupBy, number 2");
}

#[track_caller]
fn assert_reported(wrong: &[String], place: &str) {
    assert!(
        wrong.iter().any(|error| error.starts_with(place)),
        "{place} was not reported: {wrong:?}"
    );
}

fn with(name: &str, spoil: fn(&mut Entry)) -> Dictionary {
    let mut dictionary = Dictionary::load();
    let entry = dictionary.types.get_mut(name);
    spoil(entry.unwrap_or_else(|| panic!("the dictionary has no type {name}")));
    dictionary
}
