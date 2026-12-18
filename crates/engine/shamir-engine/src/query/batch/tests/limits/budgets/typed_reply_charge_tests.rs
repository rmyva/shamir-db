//! The typed-reply byte charge: codec-independent and proportional.
//!
//! A typed reply record (`QueryRecord::TypedReply`) is the record-slot carrier
//! of the registered admin reply families (reply ids 0–2, 4–8). Its charge is
//! computed from the reply's own `Serialize`, which selects the numeric
//! `{id: payload}` envelope in wire mode — and that envelope's unsigned key is
//! not a `QueryValue` map key. A mode-dependent walk therefore collapses the
//! whole payload to a bare `Null` and silently frees the budget of exactly the
//! families whose payloads grow (status rows, changes-since events, migration
//! plans). These oracles pin the charge to the NAMED payload in both modes and
//! pin it to grow with the payload.

use serde::{Serialize, Serializer};
use shamir_query_types::admin::types::{
    ChangeOpKind, ChangesSinceEvent, ChangesSinceRecordChange, ChangesSinceResponse,
};
use shamir_query_types::read::{QueryRecord, QueryResult, TypedReplyDto};
use shamir_query_types::wire::codec::wire_encode;
use shamir_types::access::Actor;

use crate::query::batch::exec::exec_scope::ScopeRowMeter;
use crate::query::batch::result_size::ResultSize;

/// Drives [`ResultSize::result`] INSIDE the numeric wire mode and encodes the
/// resulting byte count, so one estimate is observable under both codecs.
struct ChargeProbe<'a>(&'a QueryResult);

impl Serialize for ChargeProbe<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u64(ResultSize::result(self.0))
    }
}

/// One changes-since reply with a `repo_bytes`-long repo name and one event
/// carrying a `payload_bytes`-long record value.
fn changes_since(repo_bytes: usize, payload_bytes: usize) -> ChangesSinceResponse {
    ChangesSinceResponse {
        changes_since: u64::MAX,
        events: vec![ChangesSinceEvent {
            repo: "r".repeat(repo_bytes),
            commit_version: u64::MAX,
            tx_id: u64::MAX,
            actor: Actor::Admin(u64::MAX),
            timestamp_ns: u64::MAX,
            changes: vec![ChangesSinceRecordChange {
                table: "t".repeat(repo_bytes),
                key: vec![1; repo_bytes],
                op: ChangeOpKind::Put,
                value: Some(vec![2; payload_bytes]),
            }],
        }],
        gap_at: Some(u64::MAX),
        visible_through: Some(u64::MAX),
    }
}

fn typed_result(response: ChangesSinceResponse) -> QueryResult {
    QueryResult::records_only(vec![QueryRecord::TypedReply(Box::new(
        TypedReplyDto::ChangesSinceResponse(response),
    ))])
}

fn charge_in_numeric_mode(result: &QueryResult) -> u64 {
    let bytes = wire_encode(&ChargeProbe(result)).expect("charge probe encodes");
    rmp_serde::from_slice(&bytes).expect("charge probe decodes")
}

/// The same record is charged the same bytes whichever codec writes it.
#[test]
fn typed_reply_charge_is_codec_independent() {
    let small = typed_result(changes_since(8, 0));
    let large = typed_result(changes_since(2048, 16_384));
    let small_charge = ResultSize::result(&small);
    let large_charge = ResultSize::result(&large);
    assert_eq!(
        charge_in_numeric_mode(&small),
        small_charge,
        "small record: numeric-mode charge 0x{:x} != embedded charge 0x{:x}",
        charge_in_numeric_mode(&small),
        small_charge
    );
    assert_eq!(
        charge_in_numeric_mode(&large),
        large_charge,
        "large record: numeric-mode charge 0x{:x} != embedded charge 0x{:x}",
        charge_in_numeric_mode(&large),
        large_charge
    );
}

/// A bigger payload is charged more, and the charge covers both the numeric
/// envelope and the named payload the reader decodes.
#[test]
fn typed_reply_charge_grows_with_the_payload_and_covers_the_bytes() {
    let reply = TypedReplyDto::ChangesSinceResponse(changes_since(2048, 16_384));
    let record = QueryRecord::TypedReply(Box::new(reply.clone()));
    let result = QueryResult::records_only(vec![record.clone()]);
    let small_charge = ResultSize::result(&typed_result(changes_since(8, 0)));
    let charge = ResultSize::result(&result);
    assert!(
        charge > small_charge,
        "charge must grow with the payload: large=0x{charge:x} small=0x{small_charge:x}"
    );
    let numeric_len = wire_encode(&record).expect("numeric envelope").len() as u64;
    let named_len = rmp_serde::to_vec_named(&record)
        .expect("named payload")
        .len() as u64;
    assert!(
        charge >= numeric_len,
        "charge 0x{charge:x} is below the numeric record length 0x{numeric_len:x}"
    );
    assert!(
        charge >= named_len,
        "charge 0x{charge:x} is below the named record length 0x{named_len:x}"
    );
    assert_eq!(
        ScopeRowMeter::record_size(&record),
        ResultSize::typed_reply(&reply),
        "the per-record meter and the result estimate must share ONE typed-reply walk"
    );
}
