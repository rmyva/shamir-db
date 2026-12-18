//! Byte-level grant splice for the raw numeric subscription legs: a numeric
//! batch reply carries each subscribe/unsubscribe grant as a slot-qualified
//! union at `results[alias].value`, which the public `QueryValue` slot cannot
//! hold. The grant is read through the checked grant reader and replaced by
//! its named projection before the reply is decoded as a `DbResponse`.

use shamir_query_types::subscription_wire::{
    CheckedGrant, ExpectedGrant, GrantSlot, SubscriptionResultValue,
};
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::wire::db_message::DbResponse;

/// Decode a numeric reply, splicing the checked grants named by `expected`
/// (alias, expected grant) into their public named projection first.
pub(in crate::numeric) fn decode_with_grants(
    bytes: &[u8],
    expected: &[(&str, ExpectedGrant)],
) -> DbResponse {
    let expected: Vec<(String, ExpectedGrant)> = expected
        .iter()
        .map(|(alias, grant)| ((*alias).to_owned(), grant.clone()))
        .collect();
    let spliced = splice_checked_grants(bytes, &expected);
    wire_decode::<DbResponse>(&spliced).expect("decode numeric batch with spliced grants")
}

fn splice_checked_grants(bytes: &[u8], expected: &[(String, ExpectedGrant)]) -> Vec<u8> {
    if expected.is_empty() || classify_root(bytes) != RootClass::NumericMap {
        return bytes.to_vec();
    }
    let Some(results) = batch_results_span(bytes) else {
        return bytes.to_vec();
    };
    let mut replacements = Vec::new();
    for (alias, expected) in expected {
        let Some(query_result) = map_member(results, MemberKey::Str(alias)) else {
            continue;
        };
        let Some(value) = map_member(query_result, MemberKey::Id(QUERY_VALUE_ID)) else {
            continue;
        };
        let grant = GrantSlot::new(alias, value, expected.clone())
            .read()
            .unwrap_or_else(|error| panic!("invalid grant for alias {alias:?}: {error}"));
        // The named projection `QueryResultValue::Grant` decodes from is the
        // one-entry tagged map `{9|10: grant}` (SubscriptionResultValue).
        let projection = match grant {
            CheckedGrant::Subscribe(grant) => SubscriptionResultValue::Subscribe(grant),
            CheckedGrant::Unsubscribe(grant) => SubscriptionResultValue::Unsubscribe(grant),
        };
        let start = value.as_ptr() as usize - bytes.as_ptr() as usize;
        let len = skip_value(value, 1).expect("checked grant value span");
        let projection = wire_encode(&projection).expect("encode named grant projection");
        replacements.push((start, len, projection));
    }
    replacements.sort_by_key(|(start, _, _)| std::cmp::Reverse(*start));
    let mut decoded = bytes.to_vec();
    for (start, len, replacement) in replacements {
        decoded.splice(start..start + len, replacement);
    }
    decoded
}

const BATCH_ROOT_ID: u64 = 3;
const TX_BATCH_ROOT_ID: u64 = 16;
const BATCH_RESULTS_ID: u64 = 1;
const QUERY_VALUE_ID: u64 = 4;

fn batch_results_span(body: &[u8]) -> Option<&[u8]> {
    for root_id in [BATCH_ROOT_ID, TX_BATCH_ROOT_ID] {
        let Some(payload) = map_member(body, MemberKey::Id(root_id)) else {
            continue;
        };
        let batch_response = map_member(payload, MemberKey::Id(0)).unwrap_or(payload);
        if let Some(results) = map_member(batch_response, MemberKey::Id(BATCH_RESULTS_ID)) {
            return Some(results);
        }
    }
    None
}

fn classify_root(bytes: &[u8]) -> RootClass {
    let count_len = match bytes.first() {
        Some(0x80..=0x8f) => 1,
        Some(0xde) => 3,
        Some(0xdf) => 5,
        _ => return RootClass::NotNumericMap,
    };
    match bytes.get(count_len) {
        Some(0x00..=0x7f | 0xcc..=0xcf) => RootClass::NumericMap,
        _ => RootClass::NotNumericMap,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RootClass {
    NumericMap,
    NotNumericMap,
}

#[derive(Clone, Copy)]
enum MemberKey<'a> {
    Str(&'a str),
    Id(u64),
}

fn map_member<'a>(map: &'a [u8], wanted: MemberKey<'_>) -> Option<&'a [u8]> {
    let mut offset = match map.first()? {
        0x80..=0x8f => 1,
        0xde => 3,
        0xdf => 5,
        _ => return None,
    };
    let count = match map[0] {
        0x80..=0x8f => usize::from(map[0] & 0x0f),
        0xde => usize::from(u16::from_be_bytes([*map.get(1)?, *map.get(2)?])),
        0xdf => usize::try_from(u32::from_be_bytes([
            *map.get(1)?,
            *map.get(2)?,
            *map.get(3)?,
            *map.get(4)?,
        ]))
        .ok()?,
        _ => return None,
    };
    for _ in 0..count {
        let key_len = skip_value(&map[offset..], 1).ok()?;
        let key = &map[offset..offset + key_len];
        offset += key_len;
        let value_len = skip_value(&map[offset..], 1).ok()?;
        let value = &map[offset..offset + value_len];
        if key_matches(key, wanted) {
            return Some(value);
        }
        offset += value_len;
    }
    None
}

fn key_matches(key: &[u8], wanted: MemberKey<'_>) -> bool {
    match wanted {
        MemberKey::Str(wanted) => string_key(key).is_some_and(|key| key == wanted.as_bytes()),
        MemberKey::Id(wanted) => uint_key(key) == Some(wanted),
    }
}

fn string_key(key: &[u8]) -> Option<&[u8]> {
    match *key.first()? {
        0xa0..=0xbf => key.get(1..1 + usize::from(key[0] & 0x1f)),
        0xd9 => key.get(2..2 + usize::from(*key.get(1)?)),
        0xda => {
            let len = usize::from(u16::from_be_bytes([*key.get(1)?, *key.get(2)?]));
            key.get(3..3 + len)
        }
        0xdb => {
            let len = usize::try_from(u32::from_be_bytes([
                *key.get(1)?,
                *key.get(2)?,
                *key.get(3)?,
                *key.get(4)?,
            ]))
            .ok()?;
            key.get(5..5 + len)
        }
        _ => None,
    }
}

fn uint_key(key: &[u8]) -> Option<u64> {
    match *key.first()? {
        0x00..=0x7f => Some(u64::from(key[0])),
        0xcc => Some(u64::from(*key.get(1)?)),
        0xcd => Some(u64::from(u16::from_be_bytes([*key.get(1)?, *key.get(2)?]))),
        0xce => Some(u64::from(u32::from_be_bytes([
            *key.get(1)?,
            *key.get(2)?,
            *key.get(3)?,
            *key.get(4)?,
        ]))),
        0xcf => Some(u64::from_be_bytes([
            *key.get(1)?,
            *key.get(2)?,
            *key.get(3)?,
            *key.get(4)?,
            *key.get(5)?,
            *key.get(6)?,
            *key.get(7)?,
            *key.get(8)?,
        ])),
        _ => None,
    }
}

fn skip_value(data: &[u8], level: usize) -> Result<usize, ()> {
    if level > 256 {
        return Err(());
    }
    let marker = *data.first().ok_or(())?;
    let sized = |head: usize, width: usize| -> Result<usize, ()> {
        let len = data
            .get(head..head + width)
            .ok_or(())?
            .iter()
            .fold(0usize, |value, byte| (value << 8) | usize::from(*byte));
        head.checked_add(width)
            .and_then(|n| n.checked_add(len))
            .filter(|&n| n <= data.len())
            .ok_or(())
    };
    match marker {
        0x00..=0x7f | 0xe0..=0xff | 0xc0 | 0xc2..=0xc3 => Ok(1),
        0xcc | 0xd0 => data.get(1).map(|_| 2).ok_or(()),
        0xcd | 0xd1 => data.get(2).map(|_| 3).ok_or(()),
        0xce | 0xd2 => data.get(4).map(|_| 5).ok_or(()),
        0xcf | 0xd3 => data.get(8).map(|_| 9).ok_or(()),
        0xc4 | 0xd9 => sized(1, 1),
        0xc5 | 0xda => sized(1, 2),
        0xc6 | 0xdb => sized(1, 4),
        0xa0..=0xbf => data
            .get(usize::from(marker & 0x1f))
            .map(|_| usize::from(marker & 0x1f) + 1)
            .ok_or(()),
        0xd4..=0xd8 => {
            let len = (1usize << (marker - 0xd4)) + 2;
            (data.len() >= len).then_some(len).ok_or(())
        }
        0xc7 => sized(2, 1),
        0xc8 => sized(2, 2),
        0xc9 => sized(2, 4),
        0xca => data.get(4).map(|_| 5).ok_or(()),
        0xcb => data.get(8).map(|_| 9).ok_or(()),
        0x90..=0x9f | 0x80..=0x8f | 0xdc..=0xdf => {
            let (head, count) = match marker {
                0x90..=0x9f => (1, usize::from(marker & 0x0f)),
                0x80..=0x8f => (1, usize::from(marker & 0x0f) * 2),
                0xdc => (
                    3,
                    usize::from(u16::from_be_bytes([
                        *data.get(1).ok_or(())?,
                        *data.get(2).ok_or(())?,
                    ])),
                ),
                0xdd => (
                    5,
                    usize::try_from(u32::from_be_bytes([
                        *data.get(1).ok_or(())?,
                        *data.get(2).ok_or(())?,
                        *data.get(3).ok_or(())?,
                        *data.get(4).ok_or(())?,
                    ]))
                    .map_err(|_| ())?,
                ),
                0xde => (
                    3,
                    usize::from(u16::from_be_bytes([
                        *data.get(1).ok_or(())?,
                        *data.get(2).ok_or(())?,
                    ])) * 2,
                ),
                _ => (
                    5,
                    usize::try_from(u32::from_be_bytes([
                        *data.get(1).ok_or(())?,
                        *data.get(2).ok_or(())?,
                        *data.get(3).ok_or(())?,
                        *data.get(4).ok_or(())?,
                    ]))
                    .map_err(|_| ())?
                        * 2,
                ),
            };
            let mut offset = head;
            for _ in 0..count {
                offset += skip_value(data.get(offset..).ok_or(())?, level + 1)?;
            }
            Ok(offset)
        }
        _ => Err(()),
    }
}
