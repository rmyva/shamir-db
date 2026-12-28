//! Byte-exact oracles for the live replication-status reply (record ID 8).
//!
//! The numeric bytes pin the contract envelope `{8: {0: [row...]}}`
//! including the empty frame `81 08 81 00 90`, the ordinary repository row
//! and the catalogue fallback. The legacy lane-C named frames (empty
//! envelope, ordinary / installing / complete repository rows, catalogue
//! fallback, full receipt and u64 overflow) are kept as refusal stimuli:
//! the typed decode refuses them with a typed error. Every strict negative
//! of the carrier decode is asserted: ID 3, wrong IDs, string/signed keys,
//! multiple entries, trailing bytes, bad row variant, bad lineage width,
//! unknown catalogue index, and a named frame never decoding as a typed
//! reply.

use serde::Serialize;
use shamir_types::types::common::new_map_wc;
use shamir_types::types::value::QueryValue;

use crate::admin::types::repl_ops::{
    SeedCatalogueLiveStatus, SeedInstallationState, SeedLineageIdentity, SeedRepositoryLiveStatus,
    SeedStatusRow, SeedSubscriptionLiveStatus,
};
use crate::read::{QueryRecord, TypedReplyDto};
use crate::wire::codec::{wire_decode, wire_encode, StrictIdsError};

/// `s(x)` from the wire-close report: fixstr marker + literal ASCII.
fn s(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(1 + text.len());
    out.push(0xa0 + text.len() as u8);
    out.extend_from_slice(text.as_bytes());
    out
}

/// Minimal MessagePack encoding of a non-negative fixint.
fn u(value: u64) -> Vec<u8> {
    assert!(value < 128, "oracle helper covers fixints only");
    vec![value as u8]
}

fn joined(parts: &[&[u8]]) -> Vec<u8> {
    let mut out = Vec::new();
    for part in parts {
        out.extend_from_slice(part);
    }
    out
}

fn h(hex: &str) -> Vec<u8> {
    (0..hex.len())
        .step_by(2)
        .map(|start| u8::from_str_radix(&hex[start..start + 2], 16).expect("valid hex"))
        .collect()
}

/// Bounded hex of `bytes` for assertion messages: the first `limit` bytes
/// plus the total length, so a CI failure names its cause from the log.
fn hex_head(bytes: &[u8], limit: usize) -> String {
    let shown: Vec<String> = bytes
        .iter()
        .take(limit)
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!(
        "len={} [{}{}]",
        bytes.len(),
        shown.join(" "),
        if bytes.len() > limit { " ..." } else { "" }
    )
}

fn record(entries: Vec<(&str, QueryValue)>) -> QueryValue {
    let mut map = new_map_wc(entries.len());
    for (key, value) in entries {
        map.insert(key.to_owned(), value);
    }
    QueryValue::Map(map)
}

fn envelope(rows: Vec<SeedStatusRow>) -> TypedReplyDto {
    TypedReplyDto::SeedRepositoryStatusLive(SeedSubscriptionLiveStatus {
        subscriptions: rows,
    })
}

fn named_bytes(value: &impl Serialize) -> Vec<u8> {
    rmp_serde::to_vec_named(value).expect("named encode")
}

fn decode_envelope(
    bytes: &[u8],
) -> Result<TypedReplyDto, StrictIdsError<rmp_serde::decode::Error>> {
    wire_decode::<TypedReplyDto>(bytes)
}

fn lineage(seed: u8, epoch: u64) -> SeedLineageIdentity {
    SeedLineageIdentity {
        lineage_id: [seed; 16],
        history_epoch: epoch,
    }
}

fn bytes16(seed: u8) -> Vec<u8> {
    vec![seed; 16]
}

fn repository_row(installation: SeedInstallationState) -> SeedRepositoryLiveStatus {
    let enriched = installation != SeedInstallationState::Ordinary;
    // Ordinary follows the wire-close report capture (bookmark 0, next 1,
    // consistent 0); the enriched rows carry real positions in the receipt.
    let (bookmark, next, consistent) = if enriched {
        (Some(5), Some(6), Some(4))
    } else {
        (Some(0), Some(1), Some(0))
    };
    let (identity, receipt) = if enriched {
        (Some(lineage(1, 7)), Some([2; 16]))
    } else {
        (None, None)
    };
    let message = match installation {
        SeedInstallationState::Ordinary => None,
        SeedInstallationState::Installing => Some(String::from("seed in progress")),
        SeedInstallationState::Complete => Some(String::from("seed complete")),
    };
    let (digest, source, schema) = if enriched {
        (
            Some(String::from("dg")),
            Some(String::from("src")),
            Some(String::from("sd")),
        )
    } else {
        (None, None, None)
    };
    SeedRepositoryLiveStatus {
        db: String::from("d"),
        repo: String::from("r"),
        name: String::from("s"),
        state: String::from("paused"),
        subscription_state: String::from("paused"),
        status_message: message,
        last_terminal_reason: None,
        recorded_identity: identity,
        observed_identity: None,
        upstream_bookmark: bookmark,
        next_pull_version: next,
        local_consistent_version: consistent,
        certified_gap_first: None,
        certified_gap_through: None,
        artifact_digest: digest,
        source_db: source,
        source_repo: if enriched {
            Some(String::from("r"))
        } else {
            None
        },
        source_lineage_id: receipt,
        source_history_epoch: enriched.then_some(u64::MAX),
        seed_source_version: enriched.then_some(9),
        local_baseline_version: enriched.then_some(3),
        schema_digest: schema,
        installation_state: installation,
    }
}

fn repository_ordinary_named() -> Vec<u8> {
    joined(&[
        &joined(&[&[0x81], &s("subscriptions"), &[0x91], &[0xde, 0x00, 0x17]]),
        &joined(&[&s("db"), &s("d")]),
        &joined(&[&s("repo"), &s("r")]),
        &joined(&[&s("name"), &s("s")]),
        &joined(&[&s("state"), &s("paused")]),
        &joined(&[&s("subscription_state"), &s("paused")]),
        &joined(&[&s("status_message"), &[0xc0]]),
        &joined(&[&s("last_terminal_reason"), &[0xc0]]),
        &joined(&[&s("recorded_identity"), &[0xc0]]),
        &joined(&[&s("observed_identity"), &[0xc0]]),
        &joined(&[&s("upstream_bookmark"), &[0x00]]),
        &joined(&[&s("next_pull_version"), &[0x01]]),
        &joined(&[&s("local_consistent_version"), &[0x00]]),
        &joined(&[&s("certified_gap_first"), &[0xc0]]),
        &joined(&[&s("certified_gap_through"), &[0xc0]]),
        &joined(&[&s("artifact_digest"), &[0xc0]]),
        &joined(&[&s("source_db"), &[0xc0]]),
        &joined(&[&s("source_repo"), &[0xc0]]),
        &joined(&[&s("source_lineage_id"), &[0xc0]]),
        &joined(&[&s("source_history_epoch"), &[0xc0]]),
        &joined(&[&s("seed_source_version"), &[0xc0]]),
        &joined(&[&s("local_baseline_version"), &[0xc0]]),
        &joined(&[&s("schema_digest"), &[0xc0]]),
        &joined(&[&s("installation_state"), &s("ordinary")]),
    ])
}

fn identity_named(identity: &SeedLineageIdentity) -> Vec<u8> {
    // A 16-element array has no fixarray form: rmp writes the array16
    // header `dc 00 10` (observed from the real encoder).
    let mut bytes = joined(&[&s("lineage_id"), &[0xdc, 0x00, 0x10]]);
    bytes.extend_from_slice(&identity.lineage_id);
    bytes.extend(&s("history_epoch"));
    bytes.extend(&u(identity.history_epoch));
    bytes
}

/// Enriched receipt fields shared by the installing and complete rows: the
/// eight receipt keys overwrite their nil slots in place. The u64-max
/// history epoch is an EXACT msgpack uint64 (`cf ff ff ff ff ff ff ff ff`)
/// in the typed named form — the decimal-string lowering belongs only to
/// the legacy QueryValue producer record.
fn receipt_named(message: &str) -> Vec<u8> {
    joined(&[
        &joined(&[&s("status_message"), &s(message)]),
        &joined(&[&s("last_terminal_reason"), &[0xc0]]),
        &joined(&[
            &s("recorded_identity"),
            &[0x82],
            &identity_named(&lineage(1, 7)),
        ]),
        &joined(&[&s("observed_identity"), &[0xc0]]),
        &joined(&[&s("upstream_bookmark"), &[0x05]]),
        &joined(&[&s("next_pull_version"), &[0x06]]),
        &joined(&[&s("local_consistent_version"), &[0x04]]),
        &joined(&[&s("certified_gap_first"), &[0xc0]]),
        &joined(&[&s("certified_gap_through"), &[0xc0]]),
        &joined(&[&s("artifact_digest"), &s("dg")]),
        &joined(&[&s("source_db"), &s("src")]),
        &joined(&[&s("source_repo"), &s("r")]),
        &joined(&[&s("source_lineage_id"), &[0xdc, 0x00, 0x10], &bytes16(2)]),
        &joined(&[
            &s("source_history_epoch"),
            &[0xcf, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff],
        ]),
        &joined(&[&s("seed_source_version"), &[0x09]]),
        &joined(&[&s("local_baseline_version"), &[0x03]]),
        &joined(&[&s("schema_digest"), &s("sd")]),
    ])
}

fn repository_enriched_named(installation: SeedInstallationState) -> Vec<u8> {
    let (message, tail) = match installation {
        SeedInstallationState::Installing => ("seed in progress", s("installing")),
        _ => ("seed complete", s("complete")),
    };
    joined(&[
        &joined(&[&[0x81], &s("subscriptions"), &[0x91], &[0xde, 0x00, 0x17]]),
        &joined(&[&s("db"), &s("d")]),
        &joined(&[&s("repo"), &s("r")]),
        &joined(&[&s("name"), &s("s")]),
        &joined(&[&s("state"), &s("paused")]),
        &joined(&[&s("subscription_state"), &s("paused")]),
        &receipt_named(message),
        &joined(&[&s("installation_state"), &tail]),
    ])
}

/// The wire-close report's catalogue fallback, token for token: exactly the
/// read-back record, omissions preserved, no row-kind field.
fn catalogue_fallback_record() -> QueryValue {
    record(vec![
        ("name", QueryValue::Str(String::from("s"))),
        ("upstream", QueryValue::Str(String::from("peer"))),
        ("publication", QueryValue::Str(String::from("p"))),
        ("profile", QueryValue::Str(String::from("f"))),
        ("binding_version", QueryValue::Int(1)),
        ("binding_generation", QueryValue::Int(1)),
        (
            "binding_destinations",
            QueryValue::List(vec![record(vec![
                ("db", QueryValue::Str(String::from("d"))),
                ("repo", QueryValue::Str(String::from("r"))),
            ])]),
        ),
        ("state", QueryValue::Str(String::from("paused"))),
    ])
}

fn catalogue_fallback_named() -> Vec<u8> {
    joined(&[
        &joined(&[&[0x81], &s("subscriptions"), &[0x91], &[0x88]]),
        &joined(&[&s("name"), &s("s")]),
        &joined(&[&s("upstream"), &s("peer")]),
        &joined(&[&s("publication"), &s("p")]),
        &joined(&[&s("profile"), &s("f")]),
        &joined(&[&s("binding_version"), &[0x01]]),
        &joined(&[&s("binding_generation"), &[0x01]]),
        &joined(&[
            &s("binding_destinations"),
            &[0x91, 0x82],
            &s("db"),
            &s("d"),
            &s("repo"),
            &s("r"),
        ]),
        &joined(&[&s("state"), &s("paused")]),
    ])
}

/// A catalogue row with the full receipt, quarantine additions, and BOTH
/// presence shapes of `status_message` (`seed_resume_validated` and
/// `resync_from_receipt` stay omitted).
fn catalogue_full_record(with_status_message: bool) -> QueryValue {
    let mut entries = vec![
        ("name", QueryValue::Str(String::from("s"))),
        ("upstream", QueryValue::Str(String::from("peer"))),
        ("publication", QueryValue::Str(String::from("p"))),
        ("profile", QueryValue::Str(String::from("f"))),
        ("binding_version", QueryValue::Int(2)),
        ("binding_generation", QueryValue::Int(3)),
        (
            "binding_destinations",
            QueryValue::List(vec![record(vec![
                ("db", QueryValue::Str(String::from("d"))),
                ("repo", QueryValue::Str(String::from("r"))),
            ])]),
        ),
        ("state", QueryValue::Str(String::from("paused"))),
        (
            "seed_receipt",
            record(vec![
                ("artifact_digest", QueryValue::Str(String::from("dg"))),
                ("source_db", QueryValue::Str(String::from("src"))),
                ("source_repo", QueryValue::Str(String::from("r"))),
                (
                    "source_identity",
                    record(vec![
                        (
                            "lineage_id",
                            QueryValue::List(
                                (1u8..=16)
                                    .map(|byte| QueryValue::Int(i64::from(byte)))
                                    .collect(),
                            ),
                        ),
                        ("history_epoch", QueryValue::Int(7)),
                    ]),
                ),
                ("schema_digest", QueryValue::Str(String::from("sd"))),
                ("source_version", QueryValue::Int(9)),
                ("local_baseline", QueryValue::Int(3)),
            ]),
        ),
        ("quarantined", QueryValue::Bool(true)),
    ];
    if with_status_message {
        entries.push((
            "status_message",
            QueryValue::Str(String::from("recovering")),
        ));
    } else {
        entries.push(("status_message", QueryValue::Null));
    }
    record(entries)
}

fn catalogue_row(record: QueryValue) -> SeedStatusRow {
    SeedStatusRow::Catalogue(SeedCatalogueLiveStatus::from_record(record).expect("modelled row"))
}

#[test]
fn empty_envelope_numeric_bytes_are_pinned() {
    let reply = envelope(Vec::new());
    let legacy_named = joined(&[&[0x81], &s("subscriptions"), &[0x90]]);
    assert!(
        decode_envelope(&legacy_named).is_err(),
        "the legacy named envelope is refused"
    );
    assert_eq!(wire_encode(&reply).unwrap(), h("8108810090"));
    assert_eq!(
        decode_envelope(&h("8108810090")).expect("empty envelope decodes"),
        reply
    );
}

#[test]
fn repository_ordinary_row_refuses_the_legacy_named_form_and_round_trips_numerically() {
    let row = SeedStatusRow::Repository(Box::new(repository_row(SeedInstallationState::Ordinary)));
    let legacy = repository_ordinary_named();
    assert!(
        rmp_serde::from_slice::<SeedSubscriptionLiveStatus>(&legacy).is_err(),
        "the legacy named repository row is refused"
    );
    assert!(decode_envelope(&legacy).is_err());
    let reply = envelope(vec![row]);
    let bytes = wire_encode(&reply).unwrap();
    let decoded = decode_envelope(&bytes).expect("numeric repository row decodes");
    assert_eq!(decoded, reply);
    let TypedReplyDto::SeedRepositoryStatusLive(envelope) = decoded else {
        panic!("expected the seed-status typed reply");
    };
    let SeedStatusRow::Repository(fields) = envelope.subscriptions.first().unwrap() else {
        panic!("expected repository row");
    };
    assert_eq!(fields.installation_state, SeedInstallationState::Ordinary);
    assert_eq!(fields.status_message, None);
    assert_eq!(fields.recorded_identity, None);
    assert_eq!(fields.upstream_bookmark, Some(0));
    assert_eq!(fields.next_pull_version, Some(1));
    assert_eq!(fields.local_consistent_version, Some(0));
    assert_eq!(fields.source_lineage_id, None);
    assert_eq!(fields.source_history_epoch, None);
}

#[test]
fn repository_installing_row_overwrites_receipt_slots_in_place() {
    let row =
        SeedStatusRow::Repository(Box::new(repository_row(SeedInstallationState::Installing)));
    let legacy = repository_enriched_named(SeedInstallationState::Installing);
    assert!(
        rmp_serde::from_slice::<SeedSubscriptionLiveStatus>(&legacy).is_err(),
        "the legacy named installing row is refused"
    );
    let reply = envelope(vec![row]);
    let decoded = decode_envelope(&wire_encode(&reply).unwrap()).expect("numeric row decodes");
    assert_eq!(decoded, reply);
    let TypedReplyDto::SeedRepositoryStatusLive(envelope) = decoded else {
        panic!("expected the seed-status typed reply");
    };
    let SeedStatusRow::Repository(fields) = envelope.subscriptions.first().unwrap() else {
        panic!("expected repository row");
    };
    assert_eq!(fields.installation_state, SeedInstallationState::Installing);
    assert_eq!(fields.status_message.as_deref(), Some("seed in progress"));
    assert_eq!(fields.recorded_identity, Some(lineage(1, 7)));
    assert_eq!(fields.upstream_bookmark, Some(5));
    assert_eq!(fields.next_pull_version, Some(6));
    assert_eq!(fields.local_consistent_version, Some(4));
    assert_eq!(fields.artifact_digest.as_deref(), Some("dg"));
    assert_eq!(fields.source_db.as_deref(), Some("src"));
    assert_eq!(fields.source_repo.as_deref(), Some("r"));
    assert_eq!(fields.source_lineage_id, Some([2; 16]));
    assert_eq!(fields.source_history_epoch, Some(u64::MAX));
    assert_eq!(fields.seed_source_version, Some(9));
    assert_eq!(fields.local_baseline_version, Some(3));
    assert_eq!(fields.schema_digest.as_deref(), Some("sd"));
}

#[test]
fn repository_complete_row_refuses_the_legacy_named_form_and_round_trips_numerically() {
    let row = SeedStatusRow::Repository(Box::new(repository_row(SeedInstallationState::Complete)));
    let legacy = repository_enriched_named(SeedInstallationState::Complete);
    assert!(
        rmp_serde::from_slice::<SeedSubscriptionLiveStatus>(&legacy).is_err(),
        "the legacy named complete row is refused"
    );
    let reply = envelope(vec![row]);
    let decoded = decode_envelope(&wire_encode(&reply).unwrap()).expect("numeric row decodes");
    assert_eq!(decoded, reply);
    let TypedReplyDto::SeedRepositoryStatusLive(envelope) = decoded else {
        panic!("expected the seed-status typed reply");
    };
    let SeedStatusRow::Repository(fields) = envelope.subscriptions.first().unwrap() else {
        panic!("expected repository row");
    };
    assert_eq!(fields.installation_state, SeedInstallationState::Complete);
    assert_eq!(fields.status_message.as_deref(), Some("seed complete"));
    assert_eq!(fields.recorded_identity, Some(lineage(1, 7)));
    assert_eq!(fields.upstream_bookmark, Some(5));
    assert_eq!(fields.source_lineage_id, Some([2; 16]));
    assert_eq!(fields.source_history_epoch, Some(u64::MAX));
    assert_eq!(fields.schema_digest.as_deref(), Some("sd"));
}

#[test]
fn legacy_named_catalogue_fallback_is_refused() {
    let row = catalogue_row(catalogue_fallback_record());
    let legacy = catalogue_fallback_named();
    assert!(
        rmp_serde::from_slice::<SeedSubscriptionLiveStatus>(&legacy).is_err(),
        "the legacy named catalogue row is refused"
    );
    // The envelope prefix is the outer map (1) + the fixstr `subscriptions`
    // (14) + the list marker (1) = 16 bytes; the row follows.
    assert!(rmp_serde::from_slice::<SeedCatalogueLiveStatus>(&legacy[16..]).is_err());
    let reply = envelope(vec![row]);
    assert_eq!(
        decode_envelope(&wire_encode(&reply).unwrap()).expect("numeric catalogue decodes"),
        reply
    );
}

#[test]
fn catalogue_full_receipt_row_keeps_order_and_presence_shapes() {
    for with_status_message in [true, false] {
        let record = catalogue_full_record(with_status_message);
        let row = catalogue_row(record.clone());
        let reply = envelope(vec![row]);
        let bytes = wire_encode(&reply).unwrap();
        let decoded = decode_envelope(&bytes).expect("numeric full receipt decodes");
        assert_eq!(decoded, reply);
        // Re-encoding the decoded row is byte-exact (order preserved).
        assert_eq!(wire_encode(&decoded).unwrap(), bytes);
        let TypedReplyDto::SeedRepositoryStatusLive(envelope) = decoded else {
            panic!("expected the seed-status typed reply");
        };
        let SeedStatusRow::Catalogue(fields) = envelope.subscriptions.first().unwrap() else {
            panic!("expected catalogue row");
        };
        let QueryValue::Map(map) = fields.fields() else {
            panic!("expected record map");
        };
        let QueryValue::Map(original) = &record else {
            panic!("expected record map");
        };
        assert_eq!(
            map.keys().collect::<Vec<_>>(),
            original.keys().collect::<Vec<_>>(),
            "numeric projection must preserve the record key order"
        );
        // Present nil is distinct from omitted.
        if with_status_message {
            assert_eq!(
                fields.get("status_message"),
                Some(&QueryValue::Str(String::from("recovering")))
            );
        } else {
            assert_eq!(fields.get("status_message"), Some(&QueryValue::Null));
        }
        assert!(fields.get("resync_from_receipt").is_none());
        assert!(fields.get("seed_resume_validated").is_none());
    }
}

#[test]
fn numeric_envelope_and_row_bytes_are_pinned() {
    let ordinary = envelope(vec![SeedStatusRow::Repository(Box::new(repository_row(
        SeedInstallationState::Ordinary,
    )))]);
    assert_eq!(
        wire_encode(&ordinary).unwrap(),
        h("81088100918100de001700a16401a17202a17303a670617573656404a670617573656405c006c007c008c009000a010b000cc00dc00ec00fc010c011c012c013c014c015c01600"),
    );
    let fallback = envelope(vec![catalogue_row(catalogue_fallback_record())]);
    // Numeric tag 1 with contract indexes 0-7; destinations are the typed
    // {0: db, 1: repo} pair.
    let fallback_hex =
        "810881009181018800a17301a47065657202a17003a1660401050106918200a16401a17207a6706175736564";
    assert_eq!(wire_encode(&fallback).unwrap(), h(fallback_hex));
    assert_eq!(
        decode_envelope(&h(fallback_hex)).expect("numeric catalogue decodes"),
        fallback
    );
}

#[test]
fn full_catalogue_receipt_projects_the_typed_nested_indexes() {
    let row = catalogue_row(catalogue_full_record(true));
    let bytes = wire_encode(&envelope(vec![row])).unwrap();
    let decoded = decode_envelope(&bytes).expect("numeric full receipt decodes");
    let TypedReplyDto::SeedRepositoryStatusLive(envelope) = decoded else {
        panic!("expected the seed-status typed reply");
    };
    let SeedStatusRow::Catalogue(fields) = envelope.subscriptions.first().unwrap() else {
        panic!("expected catalogue row");
    };
    let QueryValue::Map(map) = fields.fields() else {
        panic!("expected record map");
    };
    assert_eq!(
        map.keys().map(String::as_str).collect::<Vec<_>>(),
        vec![
            "name",
            "upstream",
            "publication",
            "profile",
            "binding_version",
            "binding_generation",
            "binding_destinations",
            "state",
            "seed_receipt",
            "quarantined",
            "status_message",
        ],
    );
    let identity = fields
        .get("seed_receipt")
        .and_then(|receipt| receipt.get("source_identity"))
        .expect("typed identity");
    assert!(identity.get("lineage_id").is_some());
    assert_eq!(identity.get("history_epoch"), Some(&QueryValue::Int(7)));
}

#[test]
fn u64_overflow_window_is_exact_numeric_and_refused_named() {
    let mut row = repository_row(SeedInstallationState::Ordinary);
    row.upstream_bookmark = Some(i64::MAX as u64 + 1);
    let reply = envelope(vec![SeedStatusRow::Repository(Box::new(row))]);
    // Numeric: the exact u64 rides the wire (cf uint64).
    let bytes = wire_encode(&reply).unwrap();
    assert_eq!(
        decode_envelope(&bytes).unwrap(),
        reply,
        "numeric overflow window must round-trip"
    );
    let bookmark_pos = bytes
        .windows(9)
        .position(|window| window == [0x09, 0xcf, 0x80, 0, 0, 0, 0, 0, 0])
        .expect("exact uint64 bookmark at index 9");
    assert_eq!(bytes[bookmark_pos + 2], 0x80);
    // The legacy named producer lowers such a leaf to a decimal STRING;
    // the strict typed decode refuses that shape (never guesses u64).
    let legacy = record(vec![
        (
            "subscription_state",
            QueryValue::Str(String::from("paused")),
        ),
        (
            "upstream_bookmark",
            QueryValue::Str(String::from("9223372036854775808")),
        ),
    ]);
    let legacy_envelope = named_bytes(&record(vec![(
        "subscriptions",
        QueryValue::List(vec![legacy]),
    )]));
    assert!(
        rmp_serde::from_slice::<SeedSubscriptionLiveStatus>(&legacy_envelope).is_err(),
        "the strict named decode refuses the legacy decimal-string bookmark: {}",
        hex_head(&legacy_envelope, 24)
    );
    // The typed reply's own named encoding (tagged row, string keys) is
    // refused by both decoders.
    let named = named_bytes(&reply);
    assert!(
        rmp_serde::from_slice::<SeedSubscriptionLiveStatus>(&named).is_err(),
        "the typed named encoding is refused: {}",
        hex_head(&named, 24)
    );
    assert!(decode_envelope(&named).is_err());
}

#[test]
fn carrier_refuses_reserved_id_3_and_wrong_ids() {
    assert!(
        decode_envelope(&h("8103810090")).is_err(),
        "ID 3 stays forbidden"
    );
    assert!(
        decode_envelope(&h("8109810090")).is_err(),
        "ID 9 is unpinned"
    );
    assert!(decode_envelope(&h("8008")).is_err(), "empty reply map");
}

#[test]
fn carrier_refuses_string_signed_and_multiple_keys_and_trailing_bytes() {
    assert!(decode_envelope(&h("81a138810090")).is_err(), "string key");
    assert!(decode_envelope(&h("81ff80")).is_err(), "signed key");
    assert!(
        decode_envelope(&h("82088100900a80")).is_err(),
        "multiple reply entries",
    );
    assert!(
        decode_envelope(&h("810881009000")).is_err(),
        "trailing bytes"
    );
}

#[test]
fn carrier_refuses_bad_row_variant_and_bad_lineage_width() {
    assert!(
        decode_envelope(&h("8108810091810280")).is_err(),
        "row tag 2 is unpinned",
    );
    assert!(
        decode_envelope(&h("81088100918100800e")).is_err(),
        "an empty row payload is refused (23 members are required)",
    );
    assert!(
        decode_envelope(&h("8108810091810081118f000000000000000000000000000000")).is_err(),
        "a 15-byte lineage is refused",
    );
}

#[test]
fn carrier_refuses_unmodelled_catalogue_index_and_named_key() {
    assert!(
        decode_envelope(&h("81088100918101810ea178")).is_err(),
        "catalogue index 14 is unmodelled",
    );
    let mut record = catalogue_full_record(true);
    let QueryValue::Map(map) = &mut record else {
        panic!("record map");
    };
    map.insert(String::from("future_key"), QueryValue::Int(1));
    assert!(
        SeedCatalogueLiveStatus::from_record(record).is_none(),
        "an unmodelled catalogue key is refused at construction",
    );
    // The numeric decode refuses the named record map too: a real catalogue
    // writer key that the model does not carry can never enter the typed
    // form silently.
    let unknown = record_with_unknown_key();
    let bytes = rmp_serde::to_vec_named(&unknown).unwrap();
    assert!(rmp_serde::from_slice::<SeedCatalogueLiveStatus>(&bytes).is_err());
}

fn record_with_unknown_key() -> QueryValue {
    let mut record = catalogue_full_record(false);
    let QueryValue::Map(map) = &mut record else {
        panic!("record map");
    };
    map.insert(String::from("future_key"), QueryValue::Int(1));
    record
}

#[test]
fn a_named_frame_never_produces_a_typed_reply() {
    // The record carrier is numeric on every channel: the numeric envelope
    // is the only frame that yields a `TypedReply`, a named one is refused.
    let bytes = h("8108810090");
    assert!(matches!(
        rmp_serde::from_slice::<QueryRecord>(&bytes),
        Ok(QueryRecord::TypedReply(_))
    ));
    let named_envelope = joined(&[&[0x81], &s("subscriptions"), &[0x90]]);
    assert!(rmp_serde::from_slice::<QueryRecord>(&named_envelope).is_err());
    assert!(rmp_serde::from_slice::<TypedReplyDto>(&named_envelope).is_err());
    assert!(decode_envelope(&named_envelope).is_err());
}

#[test]
fn envelope_and_row_skip_unknown_members_and_refuse_duplicates() {
    // (a) The empty frame `81 08 81 00 90` gains an unknown payload member:
    // outer map stays 1 entry, the payload map grows 1 -> 2 entries
    // ((0 -> []), (9 -> nil)).
    let mut skipped = h("8108810090");
    skipped[2] = 0x82;
    skipped.extend_from_slice(&[0x09, 0xc0]);
    assert_eq!(
        decode_envelope(&skipped).expect("unknown payload member skipped"),
        envelope(Vec::new())
    );
    // The decoded value re-encodes to the unpatched canonical bytes.
    assert_eq!(wire_encode(&envelope(Vec::new())).unwrap(), h("8108810090"));

    // (b) A duplicated unknown payload id is refused: payload map 3 entries
    // ((0 -> []), (9 -> nil), (9 -> true)).
    let mut duplicated = h("8108810090");
    duplicated[2] = 0x83;
    duplicated.extend_from_slice(&[0x09, 0xc0, 0x09, 0xc2]);
    assert!(
        decode_envelope(&duplicated).is_err(),
        "a duplicated unknown payload member is refused"
    );

    // (c) The pinned ordinary row (row map 23 entries) gains an unknown row
    // member: the row map16 header `de 00 17` grows to 24 entries and the
    // appended `17 c3` is (23 -> true).
    let golden = h("81088100918100de001700a16401a17202a17303a670617573656404a670617573656405c006c007c008c009000a010b000cc00dc00ec00fc010c011c012c013c014c015c01600");
    let mut row_extra = golden.clone();
    row_extra[9] += 1;
    row_extra.extend_from_slice(&[0x17, 0xc3]);
    let expected = envelope(vec![SeedStatusRow::Repository(Box::new(repository_row(
        SeedInstallationState::Ordinary,
    )))]);
    let decoded = decode_envelope(&row_extra).expect("unknown row member skipped");
    assert_eq!(decoded, expected);
    // Re-encoding is byte-exact against the unpatched canonical row bytes.
    assert_eq!(wire_encode(&decoded).unwrap(), golden);

    // (d) A duplicated unknown row id is refused: row map grows to 25
    // entries with (23 -> true) and (23 -> false).
    let mut row_dup = golden;
    row_dup[9] += 2;
    row_dup.extend_from_slice(&[0x17, 0xc3, 0x17, 0xc2]);
    assert!(
        decode_envelope(&row_dup).is_err(),
        "a duplicated unknown row member is refused"
    );
}
