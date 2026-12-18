//! Tests for `reply_encode.rs`: named parity, the numeric path, the
//! no-fallback contract, the error `Display` contract and the body-codec
//! header parser.

use serde::{Deserialize, Serialize};

use super::super::{encode_reply, parse_body_codec_header, BodyCodec, BodyCodecHeaderError};
use crate::admin::NumDto;
use crate::batch::BatchResponse;
use crate::wire::codec::wire_decode;
use crate::wire::db_message::DbResponse;
use shamir_collections::TMap;

// --- (a) NAMED PARITY -------------------------------------------------------

/// Aggregate every refusal failure of one sample into a message string:
/// the named body codec is removed, so every sample must be refused
/// without serializing the body.
fn named_refusal_mismatch(name: &str, value: &impl Serialize) -> Option<String> {
    match encode_reply(value, BodyCodec::Named) {
        Ok(bytes) => Some(format!(
            "{name}: encode_reply(Named) unexpectedly succeeded: {:02x?}",
            bytes
        )),
        Err(error) => {
            let expected = "serialize data model is invalid: named body codec is not supported";
            if error.to_string() != expected {
                return Some(format!("{name}: refusal text {error:?} != {expected:?}"));
            }
            if error.codec != BodyCodec::Named {
                return Some(format!(
                    "{name}: refusal must report the Named codec, got {:?}",
                    error.codec
                ));
            }
            None
        }
    }
}

/// A plain struct with an optional field, serialized with the field `None`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct OptionalDto {
    note: Option<String>,
}

#[test]
fn named_body_codec_is_refused_for_every_reply_sample() {
    let error = DbResponse::Error {
        fault: Box::new(crate::wire::WireFault::code(
            crate::wire::WireFaultCode::Internal,
        )),
    };
    let pong = DbResponse::Pong;
    let batch = DbResponse::Batch {
        response: BatchResponse {
            id: 0,
            results: TMap::default(),
            execution_plan: Vec::new(),
            edge_provenance: TMap::default(),
            execution_time_us: 0,
            transaction: None,
            interner_delta: TMap::default(),
        },
    };
    let optional = OptionalDto { note: None };

    let failures: Vec<String> = [
        named_refusal_mismatch("DbResponse::Error", &error),
        named_refusal_mismatch("DbResponse::Pong", &pong),
        named_refusal_mismatch("DbResponse::Batch", &batch),
        named_refusal_mismatch("OptionalDto", &optional),
    ]
    .into_iter()
    .flatten()
    .collect();

    assert!(
        failures.is_empty(),
        "{} of 4 named refusal samples failed:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

// --- (b) NUMERIC on a stable type -------------------------------------------

#[test]
fn numeric_on_num_dto_int_5_has_exact_bytes_and_round_trips() {
    // Hand-derived numeric bytes for `NumDto::Int(5)`: a one-entry payload
    // map (`{0: 5}`) — fixmap(1), identifier 0, positive fixint 5.
    let numeric_golden: &[u8] = &[0x81, 0x00, 0x05];
    let value = NumDto::Int(5);

    let numeric = encode_reply(&value, BodyCodec::Numeric).expect("numeric encode failed");
    assert_eq!(
        numeric, numeric_golden,
        "numeric bytes of NumDto::Int(5) differ from the hand-derived golden"
    );
    assert_eq!(
        wire_decode::<NumDto>(&numeric).expect("numeric round trip failed"),
        value,
        "numeric bytes did not decode back to NumDto::Int(5)"
    );
}

// --- (c) NO FALLBACK --------------------------------------------------------

/// A type whose `Serialize` always fails, under every serializer.
struct AlwaysFails;

impl Serialize for AlwaysFails {
    fn serialize<S: serde::Serializer>(&self, _s: S) -> Result<S::Ok, S::Error> {
        Err(serde::ser::Error::custom::<&str>("nope"))
    }
}

#[test]
fn failing_serialize_errors_under_both_codecs_with_the_requested_codec() {
    for codec in [BodyCodec::Named, BodyCodec::Numeric] {
        let error =
            encode_reply(&AlwaysFails, codec).expect_err("AlwaysFails unexpectedly encoded");
        assert_eq!(
            error.codec, codec,
            "error must report the codec that was asked for"
        );
    }
}

// --- (d) Display equals the bare inner serde error text ---------------------

#[test]
fn reply_encode_error_display_equals_inner_serde_error_text() {
    let error = encode_reply(&AlwaysFails, BodyCodec::Numeric)
        .expect_err("AlwaysFails unexpectedly encoded");
    // Display is EXACTLY the inner serde error text.
    assert_eq!(error.to_string(), error.source.to_string());
    assert!(!error.to_string().is_empty());
}

// --- (e) Header parser ------------------------------------------------------

/// One parser sample: raw header values and the expected outcome.
struct HeaderCase<'a> {
    name: &'a str,
    values: &'a [&'a [u8]],
    expected: Result<Option<BodyCodec>, BodyCodecHeaderError>,
}

#[test]
fn body_codec_header_parser_full_table() {
    let cases = [
        HeaderCase {
            name: "absent",
            values: &[],
            expected: Ok(None),
        },
        HeaderCase {
            name: "named",
            values: &[b"named"],
            expected: Ok(Some(BodyCodec::Named)),
        },
        HeaderCase {
            name: "numeric",
            values: &[b"numeric"],
            expected: Ok(Some(BodyCodec::Numeric)),
        },
        HeaderCase {
            name: "NAMED uppercase",
            values: &[b"NAMED"],
            expected: Ok(Some(BodyCodec::Named)),
        },
        HeaderCase {
            name: "Numeric with surrounding spaces",
            values: &[b"  Numeric  "],
            expected: Ok(Some(BodyCodec::Numeric)),
        },
        HeaderCase {
            name: "empty value",
            values: &[b""],
            expected: Err(BodyCodecHeaderError::Invalid),
        },
        HeaderCase {
            name: "comma-joined single value",
            values: &[b"named,numeric"],
            expected: Err(BodyCodecHeaderError::Invalid),
        },
        HeaderCase {
            name: "numeric with trailing tab",
            values: &[b"numeric\t"],
            expected: Ok(Some(BodyCodec::Numeric)),
        },
        HeaderCase {
            name: "two valid values",
            values: &[b"named", b"numeric"],
            expected: Err(BodyCodecHeaderError::Duplicate),
        },
        HeaderCase {
            name: "two values, one invalid",
            values: &[b"named", b"bogus"],
            expected: Err(BodyCodecHeaderError::Duplicate),
        },
        HeaderCase {
            name: "non-UTF-8 byte string",
            values: &[b"\xff\xfe"],
            expected: Err(BodyCodecHeaderError::Invalid),
        },
        HeaderCase {
            name: "overlong value",
            values: &[b"namednamednamednamednamednamednamednamed"],
            expected: Err(BodyCodecHeaderError::Invalid),
        },
    ];

    let failures: Vec<String> = cases
        .iter()
        .filter_map(|case| {
            let actual = parse_body_codec_header(case.values.iter().copied());
            if actual == case.expected {
                None
            } else {
                Some(format!(
                    "{}: values {:?} => expected {:?}, got {:?}",
                    case.name, case.values, case.expected, actual
                ))
            }
        })
        .collect();
    assert!(
        failures.is_empty(),
        "{} of {} header parser cases failed:\n{}",
        failures.len(),
        cases.len(),
        failures.join("\n")
    );
}
