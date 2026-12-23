use shamir_connect::common::envelope::{ResponseEnvelope, ROLE_PUSH};
use shamir_query_types::subscription_wire::{decode_push, encode_push, PushKind, SubscriptionPush};

use crate::numeric::native_wire::RawNative;

#[derive(Clone)]
pub(super) enum Frame {
    Reply { rid: u64, res: Vec<u8> },
    Push(SubscriptionPush),
}

pub(super) type NumericPush = SubscriptionPush;
pub(super) type Stash = Vec<(Vec<u8>, Frame)>;

/// More pushes than any leg provokes ahead of one reply.
const PUSH_LIMIT: usize = 64;

pub(super) fn grant_prefix() -> Vec<u8> {
    vec![0x81, 0x09]
}

pub(super) fn count_occurrences(bytes: &[u8], needle: &[u8]) -> usize {
    assert!(!needle.is_empty(), "occurrence needle must not be empty");
    bytes
        .windows(needle.len())
        .filter(|window| *window == needle)
        .count()
}

pub(super) fn numeric_push_frame(push: &SubscriptionPush) -> Vec<u8> {
    let mut frame = vec![0x92, ROLE_PUSH];
    frame.extend(encode_push(push).expect("encode numeric push payload"));
    frame
}

fn classify(payload: &[u8]) -> Result<Frame, String> {
    if let Ok(response) = ResponseEnvelope::from_msgpack(payload) {
        return Ok(Frame::Reply {
            rid: u64::from(response.request_id.ok_or("response rid missing")?),
            res: response.res,
        });
    }
    if payload.get(..2) != Some([0x92, ROLE_PUSH].as_slice()) {
        return Err("unexpected non-response envelope role".to_owned());
    }
    let push =
        decode_push(&payload[2..]).map_err(|error| format!("numeric push decode: {error}"))?;
    Ok(Frame::Push(push))
}

pub(super) fn next_frame(
    raw: &mut RawNative,
    stash: &mut Stash,
) -> Result<(Vec<u8>, Frame), String> {
    if !stash.is_empty() {
        return Ok(stash.remove(0));
    }
    read_frame(raw)
}

fn read_frame(raw: &mut RawNative) -> Result<(Vec<u8>, Frame), String> {
    let payload = raw.recv_frame()?;
    let frame = classify(&payload)?;
    Ok((payload, frame))
}

pub(super) fn next_reply(
    raw: &mut RawNative,
    stash: &mut Stash,
    rid: u32,
) -> Result<Vec<u8>, String> {
    reply_past_pushes(|| read_frame(raw), stash, rid)
}

/// Read until the reply of `rid`, stashing the pushes ahead of it. The stash
/// holds pushes only, so it is not read back here. Bounded: a loop that never
/// returns outlives the test's own timeout on its blocking thread.
pub(super) fn reply_past_pushes(
    mut read: impl FnMut() -> Result<(Vec<u8>, Frame), String>,
    stash: &mut Stash,
    rid: u32,
) -> Result<Vec<u8>, String> {
    while stash.len() < PUSH_LIMIT {
        let (payload, frame) = read()?;
        match frame {
            Frame::Reply { rid: got, res } if got == u64::from(rid) => return Ok(res),
            Frame::Reply { rid: got, .. } => {
                return Err(format!("reply rid {got}, expected {rid}"))
            }
            Frame::Push(_) => stash.push((payload, frame)),
        }
    }
    Err(format!("no reply rid {rid} behind {PUSH_LIMIT} pushes"))
}

pub(super) fn next_push(
    raw: &mut RawNative,
    stash: &mut Stash,
    sub: u64,
) -> Result<(Vec<u8>, NumericPush), String> {
    let (payload, frame) = next_frame(raw, stash)?;
    match frame {
        Frame::Push(push) if push.sub == sub => Ok((payload, push)),
        Frame::Push(push) => Err(format!(
            "push for sub {} (expected {sub}), kind {:?}",
            push.sub, push.kind
        )),
        Frame::Reply { rid, .. } => Err(format!("unexpected reply rid {rid} while awaiting push")),
    }
}

pub(super) fn assert_event_frame(
    payload: &[u8],
    push: &NumericPush,
    seq: u64,
    marker_id: shamir_query_types::read::FieldId,
    marker: &str,
    version: u64,
) {
    assert_eq!(push.kind, PushKind::Event);
    assert_eq!(push.seq, seq);
    assert_eq!(payload, numeric_push_frame(push));
    let data = push.data.as_deref().expect("event carries data");
    let decoded = shamir_query_types::subscription_wire::decode_subscription_data(data)
        .expect("typed event data");
    let shamir_query_types::subscription_wire::SubscriptionData::Records(record) = decoded else {
        panic!("expected record event");
    };
    assert_eq!(record.table, "items");
    assert_eq!(
        record.op,
        shamir_query_types::subscription_wire::SubscriptionDataOp::Put
    );
    assert_eq!(record.commit_version, version);
    // DVal document maps are keyed by canonical FieldId (numeric field-ID
    // wire §B); the marker id comes from the repo's local dictionary.
    let shamir_query_types::write::DVal::Map(fields) = record.value.as_ref().expect("event value")
    else {
        panic!("event value is a document map, got {:?}", record.value);
    };
    let shamir_query_types::write::DVal::String(seen) =
        fields.get(&marker_id).expect("marker field present")
    else {
        panic!("marker field is a string, got {:?}", fields.get(&marker_id));
    };
    assert_eq!(seen, marker);
}

pub(super) fn assert_numeric_reply(rid: u32, response: &[u8], frame: &[u8]) {
    let decoded = ResponseEnvelope::from_msgpack(frame).expect("numeric response envelope");
    assert_eq!(decoded.request_id, Some(rid));
    assert_eq!(decoded.res, response);
}

pub(super) fn assert_control_frame(frame: &[u8], push: &NumericPush, kind: &str) {
    let expected_kind = match kind {
        "ready" => PushKind::Ready,
        "closed" => PushKind::Closed,
        "slow_consumer" => PushKind::SlowConsumer,
        _ => panic!("unknown control kind {kind}"),
    };
    assert_eq!(push.kind, expected_kind);
    assert!(push.data.is_none(), "control push carries no data");
    assert_eq!(frame, numeric_push_frame(push));
}
