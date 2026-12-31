use self::SpliceStep::{Key, Pos};
use crate::admin::types::schema_migration::protocol::{
    SchemaMigrationPlanRequest, SchemaMigrationPredecessor, SchemaMigrationSubmission,
    SchemaMigrationTarget,
};
use crate::read::core::field_path::OpSlot;
use crate::wire::codec::strict_ids::TolerantReplyScope;
use crate::wire::codec::{wire_decode, wire_encode};
use crate::wire::preflight::{decode_db_response, ReplyDecodeError};
use serde::Serialize;

use crate::batch::{TransactionInfo, TransactionStatus, VisibilityPendingReason, VisibilityState};
use crate::read::{QueryResult, VisibilityDependencyCode, VisibilityDependencyPending};

#[derive(Serialize)]
struct MalformedReceipt {
    tx_id: u64,
    status: TransactionStatus,
    commit_version: u64,
    materialized: bool,
}

#[derive(Serialize)]
struct MalformedResult {
    records: Vec<u8>,
    receipt: MalformedReceipt,
}

/// Numeric-wire tests inspect declaration-indexed DTO shapes.
fn numeric(value: &impl Serialize) -> (Vec<u8>, rmpv::Value) {
    let bytes = wire_encode(value).expect("numeric encode");
    let value = rmpv::decode::read_value(&mut &bytes[..]).expect("numeric MessagePack");
    (bytes, value)
}

#[test]
fn receipts_roundtrip_absence_visible_pending_and_durability_warning() {
    for visibility in [
        VisibilityState::Visible,
        VisibilityState::Pending {
            visible_through: 41,
            blocking_version: 42,
            reason: VisibilityPendingReason::Timeout,
        },
    ] {
        let result = QueryResult {
            receipt: Some(
                TransactionInfo::committed_with_error(
                    7,
                    40,
                    43,
                    true,
                    crate::wire::WireFault::code(crate::wire::WireFaultCode::WalDurability),
                )
                .with_visibility(visibility),
            ),
            ..QueryResult::default()
        };
        let (bytes, wire) = numeric(&result);
        let rmpv::Value::Map(result_fields) = &wire else {
            panic!("QueryResult must encode as a numeric map");
        };
        assert!(result_fields.iter().any(|(key, value)| {
            key.as_u64() == Some(0) && matches!(value, rmpv::Value::Map(_))
        }));
        let decoded: QueryResult = wire_decode(&bytes).unwrap();
        assert_eq!(decoded, result);
        assert_eq!(
            decoded.receipt.as_ref().unwrap().status,
            TransactionStatus::Committed
        );
    }
    // Numeric QueryResult slot 1 is records; slot 0 (receipt) is absent.
    let legacy = [0x81, 0x01, 0x90];
    let result: QueryResult = wire_decode(&legacy).unwrap();
    assert!(result.receipt.is_none());
    let (_, wire) = numeric(&result);
    let map = wire.as_map().expect("QueryResult encodes as a map");
    assert!(map.iter().all(|(key, _)| key.as_u64() != Some(0)));
}

#[test]
fn dependency_failure_has_stable_code_and_lossless_positions() {
    let failure = VisibilityDependencyPending {
        code: VisibilityDependencyCode::VisibilityDependencyPending,
        commit_version: u64::MAX,
        visible_through: u64::MAX - 2,
    };
    let (_, wire) = numeric(&failure);
    let fields = wire.as_map().expect("dependency encodes as a map");
    assert!(fields
        .iter()
        .any(|(key, value)| { key.as_u64() == Some(0) && value.as_u64() == Some(0) }));
    let bytes = wire_encode(&failure).unwrap();
    let decoded: VisibilityDependencyPending = wire_decode(&bytes).unwrap();
    assert_eq!(decoded, failure);
    let malformed = wire_encode(&MalformedResult {
        records: Vec::new(),
        receipt: MalformedReceipt {
            tx_id: 7,
            status: TransactionStatus::Committed,
            commit_version: 43,
            materialized: false,
        },
    })
    .unwrap();
    assert!(wire_decode::<QueryResult>(&malformed).is_err());
}
// #2618 compatibility-contract tests (moved here to keep
// service_receipt_tests.rs within the 1000-line layout bound).

use crate::read::receipts::{
    AccessTreeReceipt, BackupReceiptDto, CancelBackupReceipt, TypedReplyDto,
};

fn hex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).expect("test hex literal"))
        .collect::<Vec<u8>>()
}

fn repo_receipt() -> crate::read::receipts::RepoReceiptDto {
    crate::read::receipts::RepoReceiptDto::DescribeRepo(
        crate::read::receipts::DescribeRepoReceipt {
            describe_repo: "r".into(),
            repo: "d".into(),
            engine: "engine".into(),
            path: None,
            durability: crate::read::receipts::RepoDurability {
                wal_commit: Some(Some(crate::read::receipts::RepoWalCommit::Buffered)),
                wal_retention_max_bytes: Some(Some(4096)),
                on_wal_retention_exceeded: Some(Some(
                    crate::read::receipts::RepoRetentionOverflow::RefuseWrites,
                )),
                replication_serve: Some(Some(crate::read::receipts::RepoReplicationServe::Durable)),
                changelog_retention_max_age_secs: None,
                changelog_retention_max_bytes: None,
            },
            durability_override: Some(None),
            lineage_id: None,
            history_epoch: None,
        },
    )
}

fn access_tree() -> crate::read::receipts::AccessTreeReceipt {
    crate::read::receipts::AccessTreeReceipt {
        resources: crate::read::receipts::AccessTreeNode {
            name: "root".into(),
            kind: "root".into(),
            owner: 0,
            owner_name: None,
            group: None,
            group_name: None,
            mode: 511,
            setuid: true,
            children: Some(Some(vec![])),
            builtin: None,
        },
        functions: vec![crate::read::receipts::AccessTreeNode {
            name: "f".into(),
            kind: "function".into(),
            owner: 0,
            owner_name: None,
            group: None,
            group_name: None,
            mode: 511,
            setuid: false,
            children: None,
            builtin: Some(Some(true)),
        }],
        principals: crate::read::receipts::AccessPrincipals {
            users: vec![crate::read::receipts::AccessPrincipal {
                id: 1,
                name: "alice".into(),
            }],
            groups: vec![],
        },
    }
}

// #2618 tests: inside one query-version major a success reply only gains
// OPTIONAL members, so every client SKIPS an unknown member (including the
// whole value nested inside it) and refuses a duplicated member id, known
// or unknown. Each test below is RED on the old code: the hand visitors
// refused every id outside the known set, and the mirror structs refused
// unknown ids via `deny_unknown_fields` (with last-won duplicates).

#[test]
fn repo_receipt_hand_visitor_skips_unknown_member_with_nested_value() {
    // Golden repo receipt + unknown member id 9 whose value is a nested map
    // {1: "z", 2: [4096]}: the old hand visitor refused id 9 outright.
    let frame = hex("810f830000018500a17201a16402a6656e67696e650484000001cd10000200030005c0")
        .into_iter()
        .chain(hex("098201a17a0291cd1000"))
        .collect::<Vec<u8>>();
    assert_eq!(
        wire_decode::<TypedReplyDto>(&frame).unwrap(),
        TypedReplyDto::RepoReceipt(repo_receipt())
    );
}

#[test]
fn repo_receipt_hand_visitor_refuses_duplicate_unknown_and_known_members() {
    let mut base = hex("810f830000018500a17201a16402a6656e67696e650484000001cd10000200030005c0");
    // Repeated UNKNOWN id 9 — the seen-set must refuse it even though a
    // single id 9 is now skippable (old code refused only via the catch-all
    // `_` arm, i.e. also red, but for the wrong reason: the contract now
    // requires the duplicate refusal specifically).
    base[2] = 0x85; // receipt map grows 3 -> 5 entries
    let dup_unknown = base.into_iter().chain(hex("09c009c2")).collect::<Vec<u8>>();
    assert!(wire_decode::<TypedReplyDto>(&dup_unknown).is_err());
    // Repeated KNOWN id 0 — must stay refused (old-code behaviour kept).
    let mut base = hex("810f830000018500a17201a16402a6656e67696e650484000001cd10000200030005c0");
    base[2] = 0x84; // receipt map grows 3 -> 4 entries
    let dup_known = base.into_iter().chain(hex("0000")).collect::<Vec<u8>>();
    assert!(wire_decode::<TypedReplyDto>(&dup_known).is_err());
}

#[test]
fn backup_receipt_visitor_skips_unknown_member_with_nested_value() {
    // Cancel receipt + unknown member id 9 whose value is a nested array
    // [1, 2]: the old hand visitor refused id 9 outright.
    let frame = hex("811b830002018100c3")
        .into_iter()
        .chain(hex("09920102"))
        .collect::<Vec<u8>>();
    assert_eq!(
        wire_decode::<TypedReplyDto>(&frame).unwrap(),
        TypedReplyDto::BackupReceipt(BackupReceiptDto::Cancel(CancelBackupReceipt {
            cancelled: true
        }))
    );
    // Repeated UNKNOWN id 9 must be refused by the seen-set.
    let dup_unknown = hex("811b840002018100c309c309c2");
    assert!(wire_decode::<TypedReplyDto>(&dup_unknown).is_err());
    // Repeated KNOWN id 1 must stay refused (old-code behaviour kept):
    // receipt map 0x83 declares 3 entries — (0 -> 2), (1 -> {0: true}),
    // (1 -> true).
    let dup_known = hex("811b830002018100c30101");
    assert!(wire_decode::<TypedReplyDto>(&dup_known).is_err());
}

#[test]
fn access_tree_mirror_skips_unknown_member_with_nested_value() {
    // Direct mirror decode (wire_decode::<AccessTreeReceipt>): the golden
    // tree map with an extra unknown member id 12 whose value is a nested
    // map — the old `deny_unknown_fields` mirror refused it.
    let golden = hex("83008600a4726f6f7401a4726f6f74020006cd01ff07c3089001918600a16601a866756e6374696f6e020006cd01ff07c209c30282009182000101a5616c6963650190");
    // The golden bytes open with the tree map's OWN fixmap 0x83 (3 members:
    // resources, functions, principals); REPLACE it rather than prepending
    // another map header. Accept: 0x84 = 4 entries — the golden 3 plus
    // 12 -> {5: "z"} (nested map of 1 entry).
    let mut frame = golden.clone();
    frame[0] = 0x84;
    frame.extend_from_slice(&hex("0c8105a17a"));
    assert_eq!(
        wire_decode::<AccessTreeReceipt>(&frame).unwrap(),
        access_tree()
    );
    // Repeated UNKNOWN id 12 is refused by the unconditional seen-set —
    // red on the old code, which refused all unknown ids wholesale.
    // 0x85 = 5 entries: the golden 3 plus 12 -> true and 12 -> false.
    let mut dup_unknown = golden.clone();
    dup_unknown[0] = 0x85;
    dup_unknown.extend_from_slice(&hex("0cc20cc3"));
    assert!(wire_decode::<AccessTreeReceipt>(&dup_unknown).is_err());
    // Repeated KNOWN id 0 (resources) must stay refused: 0x84 = 4 entries —
    // the golden 3 plus the full re-encoding of member 0.
    let mut dup_known = golden;
    dup_known[0] = 0x84;
    dup_known.extend_from_slice(&hex("008600a4726f6f7401a4726f6f74020006cd01ff07c20890"));
    assert!(wire_decode::<AccessTreeReceipt>(&dup_known).is_err());
}

#[test]
fn changes_since_response_named_form_skips_unknown_member_with_nested_value() {
    // Named (string-keyed) form of a no-deny reply type: an unknown member
    // "extra" carrying a nested map is skipped; known members still decode.
    // Under the old contract discussion this named encoding was already
    // open, so this test pins the SKIP behaviour the numeric forms now
    // share (red only while a deny attr existed on numeric DTOs).
    let mut named = rmp_serde::to_vec_named(&crate::admin::ChangesSinceResponse {
        changes_since: 7,
        events: vec![],
        gap_at: None,
        visible_through: Some(9),
        lineage_id: None,
        history_epoch: None,
    })
    .expect("named encode");
    // The named form has four members in this fixture; grow fixmap(4) to
    // fixmap(5) for the appended unknown entry.
    named[0] += 1;
    named.extend_from_slice(&[
        0xa5, b'e', b'x', b't', b'r', b'a', // unknown key "extra"
        0x81, 0xa1, b'z', 0x01, // nested map {"z": 1} (1 entry)
    ]);
    let decoded: crate::admin::ChangesSinceResponse =
        rmp_serde::from_slice(&named).expect("unknown member must be skipped");
    assert_eq!(decoded.changes_since, 7);
    assert!(decoded.events.is_empty());
    assert_eq!(decoded.gap_at, None);
    assert_eq!(decoded.visible_through, Some(9));
    // A duplicated UNKNOWN key is refused too (symmetry with the numeric
    // wire): the fixmap 0x84 grows to 0x86 and "extra" appears twice.
    let mut duplicate = rmp_serde::to_vec_named(&crate::admin::ChangesSinceResponse {
        changes_since: 7,
        events: vec![],
        gap_at: None,
        visible_through: Some(9),
        lineage_id: None,
        history_epoch: None,
    })
    .expect("named encode");
    duplicate[0] += 2;
    duplicate.extend_from_slice(&[
        0xa5, b'e', b'x', b't', b'r', b'a', 0xc0, // "extra" -> nil
        0xa5, b'e', b'x', b't', b'r', b'a', 0xc3, // "extra" -> true
    ]);
    assert!(
        rmp_serde::from_slice::<crate::admin::ChangesSinceResponse>(&duplicate).is_err(),
        "a duplicated unknown key must be refused"
    );
}

// ── #2618 nested extension vectors ──────────────────────────────────────
//
// The shared rows named 'typed-reply-*-nested-unknown-member' carry an
// unknown member INSIDE a nested value type of a success reply
// (BufferConfigDto, Retention, FieldRuleDto, CompareDto, ForeignKeyDto,
// SchemaMigrationMetadata, SchemaMigrationPredecessor, SchemaMigrationTarget,
// ResourceRef): the tolerant reply decode skips it with everything nested
// inside it and re-encodes the canonical form; the
// '-nested-duplicate-member' twins repeat the unknown id with a nested map
// and a nested array value under a header bumped by TWO and stay refused;
// and the same nested bytes stay refused in a REQUEST dto.

const NESTED_VECTORS: &str =
    include_str!("../../../wire/tests/wire_dictionary/vectors/numeric_vectors.json");

#[test]
fn nested_unknown_member_reply_vectors_skip_and_refuse_duplicates() {
    let vectors: serde_json::Value =
        serde_json::from_str(NESTED_VECTORS).expect("numeric_vectors.json must parse");
    let mut accept = 0;
    let mut reject = 0;
    for row in vectors.as_array().expect("vector array") {
        if row["type"].as_str() == Some("TypedReplyDto") {
            let name = row["name"].as_str().unwrap_or_default();
            if let Some(family) = name.strip_suffix("-nested-unknown-member") {
                let decoded: TypedReplyDto = wire_decode(&hex(row["hex"]
                    .as_str()
                    .expect("accept hex")))
                .unwrap_or_else(|e| panic!("{family}: nested unknown member must be skipped: {e}"));
                assert_eq!(
                    hex(row["canonicalHex"].as_str().expect("canonical hex")),
                    wire_encode(&decoded).expect("re-encode"),
                    "{family}: re-encode drops the skipped nested member"
                );
                accept += 1;
            } else if let Some(family) = name.strip_suffix("-nested-duplicate-member") {
                assert!(
                    wire_decode::<TypedReplyDto>(&hex(row["hex"].as_str().expect("reject hex")))
                        .is_err(),
                    "{family}: the duplicated nested member id must be refused"
                );
                reject += 1;
            }
        }
    }
    assert!(accept >= 10, "nested accept rows missing: {accept}");
    assert!(reject >= 10, "nested reject rows missing: {reject}");
}

/// One known buffer frame with the injected unknown member 03 carrying the
/// injected value between the fixed prefix and suffix: at a shallow nesting
/// the frame is accepted (the tolerant skip), one level past the actual
/// MessagePack nesting budget (rmp-serde starts every decode with a
/// 1024-slot budget) the same frame is refused - the skipped value's
/// containers count.
#[test]
fn skipped_nested_value_counts_towards_the_depth_limit() {
    const PREFIX: &str = "811484008300cd0400010203";
    const SUFFIX: &str = "010102a17403a172";
    let frame = |value: &[u8]| {
        let mut bytes = hex(PREFIX);
        bytes.extend_from_slice(value);
        bytes.extend_from_slice(&hex(SUFFIX));
        bytes
    };
    let shallow = frame(&hex("810191c0"));
    let decoded: TypedReplyDto = wire_decode(&shallow)
        .unwrap_or_else(|e| panic!("shallow nested unknown member must be skipped: {e}"));
    assert_eq!(
        wire_encode(&decoded).expect("re-encode"),
        hex("811484008200cd04000102010102a17403a172"),
        "re-encode drops the skipped nested member"
    );
    let mut over = vec![0x91; 1030];
    over.push(0xc0);
    assert!(
        wire_decode::<TypedReplyDto>(&frame(&over)).is_err(),
        "the deep nested unknown value must be refused"
    );
}
/// The SAME nested numeric value stays refused in the strict request DTO:
/// wire_decode of the nested type itself, control against unknown.
#[test]
fn nested_unknown_members_stay_refused_in_strict_request_dtos() {
    fn strict<T: serde::de::DeserializeOwned>(control: &str, nested: &str) {
        assert!(
            wire_decode::<T>(&hex(control)).is_ok(),
            "control must decode: {control}"
        );
        assert!(
            wire_decode::<T>(&hex(nested)).is_err(),
            "nested unknown member must be refused: {nested}"
        );
    }
    strict::<crate::admin::BufferConfigDto>("8200cd04000102", "8300cd040001020900");
    strict::<crate::admin::Retention>("810164", "8201640900");
    // FieldRuleDto declares members 0..=20; the unknown nested member is 21.
    strict::<crate::admin::FieldRuleDto>(
        "8300910101a6737472696e6703c3",
        "8400910101a6737472696e6703c315810191c0",
    );
    strict::<crate::admin::CompareDto>("8200910101a13e", "8300910101a13e0900");
    strict::<crate::admin::ForeignKeyDto>("8200a170019105", "8300a1700191050900");
    strict::<crate::admin::ResourceRef>("81008100a26462", "81008200a264620900");
    strict::<crate::admin::types::schema_migration::SchemaMigrationMetadata>(
        "8400a16d010102a16e0301",
        "8500a16d010102a16e03010900",
    );
    let zeros = "0".repeat(64);
    strict::<SchemaMigrationPredecessor>(
        &format!("82010002dc0020{zeros}"),
        &format!("83010002dc0020{zeros}0900"),
    );
    strict::<crate::admin::types::schema_migration::SchemaMigrationTarget>(
        "8100b5384466626a584c7468374150767433715150677466",
        "8200b5384466626a584c74683741507674337151506774660900",
    );
}

/// Re-encode `value`, insert the unknown member `member: nil` into the
/// nested map reached by walking `path` — a numeric map KEY or, for a
/// wrapper map's single entry or an array ELEMENT, the entry/element
/// POSITION — and return the bytes. rmpv preserves key order and the
/// smallest-marker form, so the untouched bytes are identical — only the
/// injected member differs.
#[derive(Clone, Copy, Debug)]
enum SpliceStep {
    Key(u64),
    Pos(usize),
}

fn with_unknown_member(value: &impl Serialize, member: u64, path: &[SpliceStep]) -> Vec<u8> {
    let bytes = wire_encode(value).expect("encode the control value");
    let mut tree = rmpv::decode::read_value(&mut &bytes[..]).expect("rmpv decode");
    // The cursor walks `&mut Value` places; the map patterns match through
    // the reference by default binding modes (`entries` is `&mut Vec<_>`).
    let mut cursor = &mut tree;
    for step in path {
        match step {
            Key(key) => {
                let rmpv::Value::Map(entries) = &mut *cursor else {
                    panic!("expected a map along {path:?}");
                };
                // Match the key's integer on the REFERENCED value: u64 first,
                // then a NON-NEGATIVE i64 (a negative key never names a member).
                let index = entries
                    .iter()
                    .position(|(k, _)| match (k.as_u64(), k.as_i64()) {
                        (Some(unsigned), _) => unsigned == *key,
                        (_, Some(signed)) => signed >= 0 && signed as u64 == *key,
                        (None, None) => false,
                    })
                    .unwrap_or_else(|| panic!("map has no key {key} along {path:?}"));
                cursor = &mut entries.get_mut(index).expect("map entry position").1;
            }
            Pos(position) => {
                let place = &mut *cursor;
                cursor = match place {
                    rmpv::Value::Map(entries) => {
                        &mut entries.get_mut(*position).expect("map entry position").1
                    }
                    rmpv::Value::Array(elements) => {
                        elements.get_mut(*position).expect("array element position")
                    }
                    _ => panic!("expected a map or array at {step:?}"),
                };
            }
        }
    }
    let rmpv::Value::Map(entries) = &mut *cursor else {
        panic!("the splice target must be a map");
    };
    entries.push((rmpv::Value::from(member), rmpv::Value::Nil));
    let mut out = Vec::new();
    rmpv::encode::write_value(&mut out, &tree).expect("rmpv encode");
    out
}

/// Lane #2618 round 2, `BatchResponse` inside the batch reply: an unknown
/// optional member is skipped in the SUCCESS reply (and dropped on the
/// canonical re-encode) while member 6 — the tombstoned `interner_delta` —
/// stays refused in BOTH modes, and the bare strict decode keeps refusing.
#[test]
fn batch_reply_skips_unknown_member_and_keeps_the_tombstone_refused() {
    let canonical = hex("81038100840005018002900405");
    let unknown = hex("810381008500050180029004050900");
    let tombstone = hex("810381008500050180029004050680");
    let decoded: crate::wire::DbResponse =
        wire_decode(&unknown).expect("the unknown reply member must be skipped");
    assert_eq!(
        wire_encode(&decoded).expect("re-encode"),
        canonical,
        "the re-encode drops the skipped unknown member"
    );
    assert!(
        wire_decode::<crate::wire::DbResponse>(&tombstone).is_err(),
        "the tombstoned member 6 stays refused inside the success reply"
    );
    // The bare strict decode (no reply scope) keeps refusing both.
    assert!(
        wire_decode::<crate::batch::BatchResponse>(&hex("8500050180029004050900")).is_err(),
        "the bare BatchResponse decode refuses the unknown member"
    );
    assert!(
        wire_decode::<crate::batch::BatchResponse>(&hex("85000501800290040680")).is_err(),
        "the bare BatchResponse decode refuses the tombstone"
    );
    assert!(
        wire_decode::<crate::batch::BatchResponse>(&canonical[4..]).is_ok(),
        "the control frame decodes strictly"
    );
    // POSITIVE: a batch reply carrying a transaction receipt decodes whole
    // under the reply scope — the tolerance must not disturb known members,
    // and the receipt rides `BatchResponse.transaction` (member 5) intact.
    let receipt = TransactionInfo::committed_with_error(
        7,
        40,
        43,
        true,
        crate::wire::WireFault::code(crate::wire::WireFaultCode::WalDurability),
    );
    let response = crate::batch::BatchResponse {
        id: 5,
        results: Default::default(),
        execution_plan: Vec::new(),
        edge_provenance: Default::default(),
        execution_time_us: 5,
        transaction: Some(receipt),
        interner_delta: Default::default(),
    };
    let frame = wire_encode(&crate::wire::DbResponse::Batch {
        response: response.clone(),
    })
    .expect("encode the receipt-bearing batch reply");
    let decoded: crate::wire::DbResponse = wire_decode(&frame).expect("the receipt decodes");
    // `DbResponse` has no `PartialEq` (db_message.rs, hand-written codec);
    // compare the decoded batch response by value with `matches!`.
    assert!(
        matches!(&decoded, crate::wire::DbResponse::Batch { response: actual } if actual == &response),
        "the transaction receipt rides the batch reply unchanged"
    );
    assert_eq!(
        wire_encode(&decoded).expect("re-encode"),
        frame,
        "the receipt-bearing reply re-encodes byte for byte"
    );
}

/// Lane #2618 round 2, the operator status reply: an unknown member inside
/// the `DurabilityOverride` of `StatusRepository.effective` is skipped in
/// the reply, while the same override refuses it in the strict standalone
/// decode (and in an enclosing REQUEST — see the request test below).
#[test]
fn status_reply_skips_unknown_durability_override_member() {
    let canonical = hex(
        "811a81008800aa302e302e302d7465737401010202032a040005a66e6f64652d6106918500a364623001a46d61696e020003c0040707918500a364623001a46d61696e028003c0048b00c2010a02090301040a050306020702080009000a64",
    );
    let unknown = hex(
        "811a81008800aa302e302e302d7465737401010202032a040005a66e6f64652d6106918500a364623001a46d61696e020003c0040707918500a364623001a46d61696e028109c003c0048b00c2010a02090301040a050306020702080009000a64",
    );
    let decoded: crate::wire::DbResponse =
        wire_decode(&unknown).expect("the status reply must skip the unknown member");
    assert_eq!(
        wire_encode(&decoded).expect("re-encode"),
        canonical,
        "the re-encode drops the skipped unknown member"
    );
    // The same frame shape stays strict for the bare override type.
    assert!(wire_decode::<crate::durability::DurabilityOverride>(&hex("8109c0")).is_err());
    assert!(wire_decode::<crate::durability::DurabilityOverride>(&hex("80")).is_ok());
}

/// Lane #2618 round 2, `VisibilityState::Pending` (visibility replies and
/// transaction receipts): an unknown member inside the pending payload is
/// skipped in the reply and refused by the strict standalone decode.
#[test]
fn visibility_reply_skips_unknown_pending_member() {
    let canonical = hex("810182000701810183000301040200");
    let unknown = hex("8101820007018101840003010402000900");
    let decoded: crate::wire::DbResponse =
        wire_decode(&unknown).expect("the visibility reply must skip the unknown member");
    assert_eq!(
        wire_encode(&decoded).expect("re-encode"),
        canonical,
        "the re-encode drops the skipped unknown member"
    );
    assert!(
        wire_decode::<VisibilityState>(&hex("8101840003010402000900")).is_err(),
        "the strict VisibilityState decode refuses the unknown member"
    );
    assert!(
        wire_decode::<VisibilityState>(&hex("810183000301040200")).is_ok(),
        "the control Pending payload decodes strictly"
    );
    // The transaction receipt path shares the type: the strict standalone
    // TransactionInfo decode refuses the same injection inside its
    // visibility (the reply tolerance enters only at the reply boundary).
    // The visibility rides the NUMERIC member key 8 (wire_tests round-1:
    // `8: <VisibilityState>`), and the Pending encoding is the one-entry
    // `{1: payload}` map, so the splice walks Key(8) then Pos(0).
    let receipt = TransactionInfo::committed_with_error(
        7,
        40,
        43,
        true,
        crate::wire::WireFault::code(crate::wire::WireFaultCode::WalDurability),
    )
    .with_visibility(VisibilityState::Pending {
        visible_through: 41,
        blocking_version: 42,
        reason: VisibilityPendingReason::Timeout,
    });
    let injected = with_unknown_member(&receipt, 9, &[Key(8), Pos(0)]);
    assert!(
        wire_decode::<TransactionInfo>(&injected).is_err(),
        "the strict TransactionInfo decode refuses the unknown pending member"
    );
    assert!(wire_decode::<TransactionInfo>(&wire_encode(&receipt).unwrap()).is_ok());
}

/// Lane #2618 round 2, exact depth boundary: the skipped unknown value's
/// containers count towards the rmp-serde nesting budget. The frame opens
/// FOUR maps before the injected value's own containers — the reply
/// envelope map, the receipt struct map, the member-0 nested config map and
/// the injected value's own map — so 1019 nested arrays reach exactly the
/// 1023rd simultaneously-open container (the last one rmp-serde permits,
/// `codec/entry.rs`: the budget refuses entering the 1024th) and 1020
/// arrays refuse. The exact permitted depth and one above.
#[test]
fn skipped_nested_value_depth_boundary_is_exact() {
    const PREFIX: &str = "811484008300cd0400010203";
    const SUFFIX: &str = "010102a17403a172";
    let frame = |chain: usize| {
        let mut bytes = hex(PREFIX);
        // The injected value: one map plus `chain` nested arrays.
        bytes.extend_from_slice(&hex("8101"));
        bytes.extend(std::iter::repeat_n(0x91, chain));
        bytes.push(0xc0);
        bytes.extend_from_slice(&hex(SUFFIX));
        bytes
    };
    // rmp-serde skips by recursion: this many unoptimised frames outgrow the
    // stack of a test thread.
    let boundary = move || {
        let decoded: TypedReplyDto = wire_decode(&frame(1019))
            .unwrap_or_else(|e| panic!("the 1023rd open container must decode: {e}"));
        assert!(
            wire_encode(&decoded).is_ok(),
            "the decoded reply re-encodes"
        );
        assert!(
            wire_decode::<TypedReplyDto>(&frame(1020)).is_err(),
            "opening the 1024th container must be refused"
        );
    };
    std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(boundary)
        .expect("spawn the decode thread")
        .join()
        .expect("depth boundary");
}

/// Lane #2618 round 2: request strictness is tested through the decoding of
/// the ENCLOSING REQUEST, not the bare DTO — every first-round nested reply
/// type and the `FilterValue`/`RefStep` default-expression leaves included.
/// Each row injects the unknown member `9: nil` into the nested value inside
/// the real request op and refuses the whole request; the unmodified control
/// decodes.
#[test]
fn enclosing_requests_stay_strict() {
    use crate::read::core::field_path::{FieldId, IdPath};
    use crate::read::filter::{Filter, FilterValue};
    use crate::read::NavStep;

    let field1 = || IdPath::new(vec![FieldId::new(1).unwrap()]).unwrap();

    // BufferConfigDto inside `set_buffer_config`.
    let set = crate::admin::SetBufferConfigOp {
        set_buffer_config: "t".into(),
        repo: "main".into(),
        config: crate::admin::BufferConfigDto {
            max_bytes: 1024,
            max_entries: 2,
            ttl_ms: None,
        },
    };
    let injected = with_unknown_member(&set, 9, &[Key(2)]);
    assert!(
        wire_decode::<crate::admin::SetBufferConfigOp>(&injected).is_err(),
        "the request must refuse the unknown buffer-config member"
    );
    assert!(wire_decode::<crate::admin::SetBufferConfigOp>(&wire_encode(&set).unwrap()).is_ok());

    // Retention inside `set_retention`.
    let set = crate::admin::SetRetentionOp {
        set_retention: "t".into(),
        repo: "main".into(),
        retention: crate::admin::Retention {
            max_age_secs: Some(7),
            max_count: None,
            min_count: None,
        },
        hmac: None,
    };
    let injected = with_unknown_member(&set, 9, &[Key(2)]);
    assert!(
        wire_decode::<crate::admin::SetRetentionOp>(&injected).is_err(),
        "the request must refuse the unknown retention member"
    );
    assert!(wire_decode::<crate::admin::SetRetentionOp>(&wire_encode(&set).unwrap()).is_ok());

    // DurabilityOverride inside `alter_repo`.
    let alter = crate::admin::AlterRepoOp {
        alter_repo: "main".into(),
        durability: Some(crate::durability::DurabilityOverride::default()),
    };
    let injected = with_unknown_member(&alter, 9, &[Key(1)]);
    assert!(
        wire_decode::<crate::admin::AlterRepoOp>(&injected).is_err(),
        "the request must refuse the unknown durability member"
    );
    assert!(wire_decode::<crate::admin::AlterRepoOp>(&wire_encode(&alter).unwrap()).is_ok());

    // ResourceRef inside `chmod`.
    let chmod = crate::admin::ChmodOp {
        chmod: crate::admin::ResourceRef::Table {
            table: ["db".into(), "main".into(), "users".into()],
        },
        mode: 448,
        hmac: None,
    };
    let injected = with_unknown_member(&chmod, 9, &[Key(0), Pos(0)]);
    assert!(
        wire_decode::<crate::admin::ChmodOp>(&injected).is_err(),
        "the request must refuse the unknown resource-ref member"
    );
    assert!(wire_decode::<crate::admin::ChmodOp>(&wire_encode(&chmod).unwrap()).is_ok());

    // FieldRuleDto, CompareDto, ForeignKeyDto and the FilterValue/RefStep
    // default-expression leaves all ride ONE `add_schema_rule` request: the
    // rule carries a default query reference, a cross-field comparison and
    // a foreign key at once.
    let rule = crate::admin::FieldRuleDto {
        path: field1(),
        r#type: "string".into(),
        constraints: crate::admin::ConstraintsDto {
            default: Some(FilterValue::QueryRef {
                reference: crate::read::RefStep {
                    op: OpSlot(5),
                    steps: vec![NavStep::All],
                },
            }),
            compare: Some(crate::admin::CompareDto {
                other: field1(),
                op: ">".into(),
            }),
            foreign_key: Some(crate::admin::ForeignKeyDto {
                ref_table: "parent".into(),
                ref_field: field1(),
                on_delete: crate::admin::FkAction::NoAction,
                on_update: crate::admin::FkAction::NoAction,
            }),
            ..Default::default()
        },
        keyset_safe: false,
    };
    let add = crate::admin::AddSchemaRuleOp {
        add_schema_rule: "users".into(),
        repo: "main".into(),
        rule: rule.clone(),
    };
    // The flat rule member itself. FieldRuleDto declares members 0..=20
    // (member 9 is the known `max_len`), so the unknown nested member is 21.
    let injected = with_unknown_member(&add, 21, &[Key(2)]);
    assert!(
        wire_decode::<crate::admin::AddSchemaRuleOp>(&injected).is_err(),
        "the request must refuse the unknown rule member"
    );
    // The `default` FilterValue's RefStep map: rule key 12, the FilterValue
    // map's single entry, and that entry's value IS the RefStep map.
    let injected = with_unknown_member(&add, 9, &[Key(2), Key(12), Pos(0)]);
    assert!(
        wire_decode::<crate::admin::AddSchemaRuleOp>(&injected).is_err(),
        "the request must refuse the unknown query-reference field"
    );
    // The compare and foreign-key descriptors.
    let injected = with_unknown_member(&add, 9, &[Key(2), Key(16)]);
    assert!(
        wire_decode::<crate::admin::AddSchemaRuleOp>(&injected).is_err(),
        "the request must refuse the unknown compare member"
    );
    let injected = with_unknown_member(&add, 9, &[Key(2), Key(17)]);
    assert!(
        wire_decode::<crate::admin::AddSchemaRuleOp>(&injected).is_err(),
        "the request must refuse the unknown foreign-key member"
    );
    assert!(wire_decode::<crate::admin::AddSchemaRuleOp>(&wire_encode(&add).unwrap()).is_ok());

    // FilterValue/RefStep inside the request-side `Filter` grammar, decoded
    // through the ENCLOSING `DeleteOp` request (member 1 carries the
    // `where` filter). The filter rides the Eq VARIANT id 0, whose payload
    // map holds members 0 (field) and 1 (value): an unknown `Param` payload
    // member behind value tag 12, and an unknown `RefStep` field behind
    // value tag 8, each refuse the whole request.
    let param = crate::ops::write::DeleteOp {
        delete_from: "users".into(),
        where_clause: Filter::Eq {
            field: crate::read::FieldTarget::Source(field1()),
            value: FilterValue::Param {
                slot: crate::read::BindingSlot(5),
            },
        },
        select: None,
        expected_version: None,
    };
    let injected = with_unknown_member(&param, 9, &[Key(1), Key(0), Key(1), Key(12)]);
    assert!(
        wire_decode::<crate::ops::write::DeleteOp>(&injected).is_err(),
        "the request must refuse the unknown Param payload member"
    );
    assert!(wire_decode::<crate::ops::write::DeleteOp>(&wire_encode(&param).unwrap()).is_ok());

    let reference = crate::ops::write::DeleteOp {
        delete_from: "users".into(),
        where_clause: Filter::Eq {
            field: crate::read::FieldTarget::Source(field1()),
            value: FilterValue::QueryRef {
                reference: crate::read::RefStep {
                    op: OpSlot(5),
                    steps: Vec::new(),
                },
            },
        },
        select: None,
        expected_version: None,
    };
    let injected = with_unknown_member(&reference, 9, &[Key(1), Key(0), Key(1), Key(8)]);
    assert!(
        wire_decode::<crate::ops::write::DeleteOp>(&injected).is_err(),
        "the request must refuse the unknown query-reference field"
    );
    assert!(wire_decode::<crate::ops::write::DeleteOp>(&wire_encode(&reference).unwrap()).is_ok());

    // SchemaMigrationTarget, SchemaMigrationPredecessor and (inside the
    // submission) SchemaMigrationMetadata inside the plan request. The
    // three nested values decode from the round-1 strict-control frames.
    let zeros = "0".repeat(64);
    let target: SchemaMigrationTarget =
        wire_decode(&hex("8100b5384466626a584c7468374150767433715150677466")).unwrap();
    let predecessor: SchemaMigrationPredecessor =
        wire_decode(&hex(&format!("82010002dc0020{zeros}"))).unwrap();
    let metadata: crate::admin::types::schema_migration::SchemaMigrationMetadata =
        wire_decode(&hex("8400a16d010102a16e0301")).unwrap();
    let plan = SchemaMigrationPlanRequest {
        protocol_version: 1,
        target,
        expected_predecessor: predecessor,
        migrations: vec![{
            SchemaMigrationSubmission {
                metadata,
                function_dependencies: Vec::new(),
                operations: Vec::new(),
                checksum: [0; 32],
            }
        }],
    };
    let plan_request = || wire_decode::<SchemaMigrationPlanRequest>;
    let injected = with_unknown_member(&plan, 9, &[Key(1)]);
    assert!(
        plan_request()(&injected).is_err(),
        "the request must refuse the unknown migration-target member"
    );
    let injected = with_unknown_member(&plan, 9, &[Key(2)]);
    assert!(
        plan_request()(&injected).is_err(),
        "the request must refuse the unknown predecessor member"
    );
    // migrations is a Vec: Key(3) reaches the array, Pos(0) its first
    // submission, Key(0) that submission's metadata map.
    let injected = with_unknown_member(&plan, 9, &[Key(3), Pos(0), Key(0)]);
    assert!(
        plan_request()(&injected).is_err(),
        "the request must refuse the unknown migration-metadata member"
    );
    assert!(plan_request()(&wire_encode(&plan).unwrap()).is_ok());
}

/// #2618 round 2: inside a reply scope the query-reference map skips a
/// single unknown field but still refuses a REPEATED one — the same
/// seen-set the strict-ids struct map inherits to every DTO. Red on the
/// old code, whose tolerant arm skipped every unknown id without looking
/// at repeats.
#[test]
fn reply_scope_refstep_skips_one_unknown_field_and_refuses_a_repeat() {
    // {0: 5, 1: [], 9: nil} — the skippable neighbour path.
    let single = hex("83000501900900");
    // {0: 5, 1: [], 9: nil, 9: false} — the refused duplicate.
    let duplicate = hex("8400050190090009c2");
    // {0: 5, 1: [], 0: true} — a repeated KNOWN id stays refused too.
    let duplicate_known = hex("830005019000c3");
    {
        let _scope = TolerantReplyScope::enter();
        let skipped: crate::read::RefStep =
            wire_decode(&single).expect("a single unknown field is skipped in the reply scope");
        assert_eq!(skipped.op, OpSlot(5));
        assert!(skipped.steps.is_empty());
        assert!(
            wire_decode::<crate::read::RefStep>(&duplicate).is_err(),
            "the repeated unknown field must be refused"
        );
        assert!(
            wire_decode::<crate::read::RefStep>(&duplicate_known).is_err(),
            "the repeated known field must stay refused"
        );
    }
    // The request scope (no reply boundary) keeps refusing the unknown id.
    assert!(wire_decode::<crate::read::RefStep>(&single).is_err());
}

/// #2618 round 2: the peer reply gate keeps its raw-depth bound at the
/// exact edge — a batch reply whose skipped unknown member hides a chain
/// of containers reaching 256 open levels decodes, one level more (257)
/// is refused by the raw walk before any typed decode. Red while nothing
/// pinned the boundary through `decode_db_response`.
#[test]
fn peer_reply_raw_depth_boundary_is_exact_256() {
    // The canonical batch reply opens THREE maps; byte 4 is the batch
    // response map header. Member 9 is skipped in the reply scope, so its
    // value is free to be a chain of `chain` one-element arrays ending nil.
    let base = hex("81038100840005018002900405");
    let frame = |chain: usize| {
        let mut bytes = base.clone();
        bytes[4] = 0x85; // the response map grows by the unknown member
        bytes.push(0x09);
        bytes.extend(std::iter::repeat_n(0x91, chain));
        bytes.push(0xc0);
        bytes
    };
    // 3 maps + 253 arrays = exactly 256 open containers.
    let at_limit = decode_db_response(&frame(253))
        .unwrap_or_else(|e| panic!("the 256th open container must decode: {e}"));
    assert!(matches!(at_limit, crate::wire::DbResponse::Batch { .. }));
    // One more array opens the 257th container: refused by the raw bound.
    match decode_db_response(&frame(254)) {
        Err(ReplyDecodeError::Raw(_)) => {}
        other => panic!("the 257th open container must be refused raw: {other:?}"),
    }
}
