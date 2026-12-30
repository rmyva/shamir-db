//! Every typed reply in names.

use shamir_collections::TFxSet;
use shamir_query_types::read::ReplyTypeId;

use super::receipts::{typed, Typed};
use crate::tables::tables;
use crate::tests::cases::hex;
use crate::tests::replies::support::{named_record, object, unhex};
use crate::NamedErrorKind;

#[test]
fn every_typed_reply_in_names() {
    for typed in typed() {
        let named = named_record(typed.entry, &typed.reply)
            .unwrap_or_else(|error| panic!("{}: {error}", typed.name));
        assert_eq!(named, object(typed.expected), "{}: {named:#}", typed.name);
    }
}

/// The value of a change is an array of numbers on the wire and its key is BIN.
/// Each of them is read in both forms.
#[test]
fn the_bytes_of_a_change_in_both_forms() {
    let typed = typed();
    let changes = |typed: &&Typed| typed.name == "typed-reply-changes-since-events";
    let typed = typed.iter().find(changes).unwrap();
    // The key 01 02 and the value 05 c8 of the first change.
    let sent = hex(&typed.reply);
    let with = |key: &str, value: &str| {
        let reply = sent
            .replacen("c4020102", key, 1)
            .replacen("9205ccc8", value, 1);
        named_record(typed.entry, &unhex(&reply))
    };
    assert_ne!(sent.replacen("9205ccc8", "", 1), sent);
    assert_ne!(sent.replacen("c4020102", "", 1), sent);
    for (key, value) in [("c4020102", "c40205c8"), ("920102", "9205ccc8")] {
        assert_eq!(
            with(key, value).unwrap(),
            object(typed.expected),
            "{key} {value}"
        );
    }
    // No byte is above 255.
    let error = with("c4020102", "9205cd0100").unwrap_err();
    assert_eq!(error.kind, NamedErrorKind::Shape, "{error}");
}

/// Where the record begins in the replies of `support.rs`:
/// `{3: {0: {0: 1, 1: {0: {1: [`.
const RECORD: usize = 13;

/// Numbers no reply has. A new number of the codec does not compile here: it
/// needs a line in `replies.txt` and a case.
fn is_reserved(number: ReplyTypeId) -> bool {
    match number {
        ReplyTypeId::SeedRepositoryStatusReserved
        | ReplyTypeId::TableIndexDdlReceipt
        | ReplyTypeId::RetentionReceipt => true,
        ReplyTypeId::ExportStartReceipt
        | ReplyTypeId::ExportStatusReceipt
        | ReplyTypeId::ExportCancelReceipt
        | ReplyTypeId::ChangesSinceResponseDeferred
        | ReplyTypeId::SchemaMigrationApplyResultDeferred
        | ReplyTypeId::SchemaMigrationPlanResultDeferred
        | ReplyTypeId::SchemaMigrationStatusResultDeferred
        | ReplyTypeId::SeedRepositoryStatusLive
        | ReplyTypeId::ListSubscriptions
        | ReplyTypeId::ListPublications
        | ReplyTypeId::ListIndexes
        | ReplyTypeId::RepoReceipt
        | ReplyTypeId::AccessTree
        | ReplyTypeId::FunctionValidatorReceipt
        | ReplyTypeId::SchemaReceipt
        | ReplyTypeId::BufferConfig
        | ReplyTypeId::DictionaryReceipt
        | ReplyTypeId::DescribeTable
        | ReplyTypeId::ListDirectory
        | ReplyTypeId::BackupReceipt => false,
    }
}

/// Each typed reply of the codec and of the tables is the reply of some case.
#[test]
fn every_typed_reply_has_a_case() {
    let covered: TFxSet<u64> = typed()
        .iter()
        .map(|typed| match typed.reply.get(RECORD..) {
            Some([0x81, number, ..]) => u64::from(*number),
            other => panic!("{}: {other:?}", typed.name),
        })
        .collect();
    let replies = tables().unwrap().enumeration("TypedReplyDto").unwrap();
    for variant in &replies.variants {
        assert!(
            covered.contains(&variant.id),
            "the typed reply {} ({}) has no case",
            variant.name,
            variant.id
        );
    }
    assert_eq!(covered.len(), replies.variants.len());
    assert_eq!(replies.variants.len(), 20);
    for reserved in [
        ReplyTypeId::SeedRepositoryStatusReserved,
        ReplyTypeId::TableIndexDdlReceipt,
        ReplyTypeId::RetentionReceipt,
    ] {
        assert!(is_reserved(reserved));
        assert!(!covered.contains(&(reserved as u64)));
    }
    assert!(!is_reserved(ReplyTypeId::BackupReceipt));
}

/// The envelopes know every kind of the codec; each has a case above.
#[test]
fn every_kind_of_an_envelope_has_a_case() {
    let expected: String = typed().iter().map(|typed| typed.expected).collect();
    for name in [
        "RepoReceiptDto",
        "AccessReceiptDto",
        "FunctionValidatorReceiptDto",
        "SchemaReceiptDto",
        "ListDirectoryReceipt",
        "BackupReceiptDto",
    ] {
        for variant in &tables().unwrap().enumeration(name).unwrap().variants {
            // The kind stands in the record, or its first member does.
            let word = match variant.name {
                "alter_repo_durability" => "altered_repo",
                "describe_function" => "lang",
                "list_validators" => "validator_id",
                word => word,
            };
            assert!(
                expected.contains(&format!("\"{word}\"")),
                "{name}::{} has no case",
                variant.name
            );
        }
    }
}
