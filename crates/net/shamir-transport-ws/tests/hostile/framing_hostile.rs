//! Hostile-input properties for the WS framing layer (prefixed/raw modes,
//! frame/message caps, control frames, truncation, masking, clean close).

use futures_util::stream::iter as stream_iter;
use futures_util::{FutureExt, SinkExt, StreamExt};
use shamir_transport_ws::framing::{
    ws_recv_into_stream, ws_recv_into_stream_observing, ws_recv_raw_into_stream_observing,
    ws_send_sink, ws_send_sink_raw, HeartbeatState, WsFrameError, MAX_WS_FRAME_SIZE,
};
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio_tungstenite::tungstenite::protocol::frame::coding::{Control, OpCode};
use tokio_tungstenite::tungstenite::protocol::frame::{Frame, FrameHeader};
use tokio_tungstenite::tungstenite::Message;

use super::alloc;
use super::cases::{diag, hex_head, run_case};
use super::peer::{
    binary_header, captured_prefixed_frame, captured_raw_frame, control_wire_frame,
    encode_wire_frame, log_snapshot, parse_wire_frame, ping_wire_frame, server_and_raw, teed_pair,
    write_raw_then_eof,
};
use super::rng::{Xorshift, MUTATION_SEED, RANDOM_SEED};

const REPLACEMENT_BYTES: [u8; 4] = [0x00, 0xff, 0x7f, 0x80];
const SEED_LEN: usize = 128;
const RANDOM_CASES: usize = 32;

/// Accepted-seed control: `decode(encode(x)) == x` as DECODED VALUES, the
/// encoder bytes are canonical (`len_be || payload`), and the first client
/// frame is masked.
#[tokio::test]
async fn accepted_seed_control_round_trip_and_canonical() {
    let seed = Xorshift::new(MUTATION_SEED).bytes(SEED_LEN);

    // Prefixed producer capture: parse the real header and inner prefix,
    // never hard-code offset/length interpretation.
    let d = diag("seed-control-send", 0, 0, &seed);
    let wire = captured_prefixed_frame(&seed).await;
    let (header, _header_len, body) = parse_wire_frame(&wire);
    assert!(
        header.mask.is_some(),
        "{d}: first client frame must be masked; wire={}",
        hex_head(&wire)
    );
    assert!(
        body.len() >= 4,
        "{d}: prefixed body must carry its prefix; wire={}",
        hex_head(&wire)
    );
    let declared = u32::from_be_bytes([body[0], body[1], body[2], body[3]]) as usize;
    assert_eq!(
        declared,
        seed.len(),
        "{d}: parsed prefix must declare the payload"
    );
    let mut expected_body = (seed.len() as u32).to_be_bytes().to_vec();
    expected_body.extend_from_slice(&seed);
    assert_eq!(
        &body[..],
        &expected_body[..],
        "{d}: encoder bytes are canonical"
    );

    let (mut server, client, _log) = teed_pair().await;
    let (mut sink, _stream) = client.split();
    let seed2 = seed.clone();
    let send = run_case(
        d.clone(),
        async move { ws_send_sink(&mut sink, &seed2).await },
    );
    let recv = run_case(diag("seed-control-recv", 0, 0, &seed), async move {
        let mut buf = Vec::new();
        let r = ws_recv_into_stream(&mut server, MAX_WS_FRAME_SIZE, &mut buf).await;
        (r, buf)
    });
    let (sent, (received, buf)) = tokio::join!(send, recv);
    sent.unwrap_or_else(|e| panic!("{d}: seed send failed: {e:?}"));
    received.unwrap_or_else(|e| panic!("{d}: seed recv failed: {e:?}"));
    assert_eq!(buf, seed, "{d}: decoded value must equal the seed");

    // Raw producer capture: canonical body, masked frame, raw round trip.
    let raw_wire = captured_raw_frame(&seed).await;
    let (raw_header, _raw_len, raw_body) = parse_wire_frame(&raw_wire);
    let d = diag("seed-control-raw-send", 0, 0, &seed);
    assert!(
        raw_header.mask.is_some(),
        "{d}: raw capture frame must be masked; wire={}",
        hex_head(&raw_wire)
    );
    assert_eq!(
        &raw_body[..],
        &seed[..],
        "{d}: raw capture body must be exactly the seed; wire={}",
        hex_head(&raw_wire)
    );
    let (mut server, mut client, _log) = teed_pair().await;
    let heartbeat = HeartbeatState::default();
    let seed3 = seed.clone();
    let (received, buf) = run_case(d.clone(), async move {
        ws_send_sink_raw(&mut client, &seed3)
            .await
            .expect("raw seed send");
        let mut buf = Vec::new();
        let r =
            ws_recv_raw_into_stream_observing(&mut server, MAX_WS_FRAME_SIZE, &mut buf, &heartbeat)
                .await;
        (r, buf)
    })
    .await;
    received.unwrap_or_else(|e| panic!("{d}: raw seed recv failed: {e:?}"));
    assert_eq!(buf, seed, "{d}: raw decoded value must equal the seed");
}

/// Prefixed and raw modes are distinguished correctly; cross-mode reads
/// yield typed refusals or exactly-predicted decoded values.
#[tokio::test]
async fn prefixed_and_raw_modes_are_distinguished() {
    let seed = Xorshift::new(MUTATION_SEED.wrapping_add(7)).bytes(SEED_LEN);

    // Prefixed in prefixed mode: decoded == seed.
    let (mut server, client, _log) = teed_pair().await;
    {
        let (mut sink, _stream) = client.split();
        let seed2 = seed.clone();
        let d = diag("mode-prefixed", 0, 0, &seed);
        let (r, buf) = run_case(d.clone(), async move {
            ws_send_sink(&mut sink, &seed2).await.expect("seed send");
            let mut buf = Vec::new();
            let r = ws_recv_into_stream(&mut server, MAX_WS_FRAME_SIZE, &mut buf).await;
            (r, buf)
        })
        .await;
        r.unwrap_or_else(|e| panic!("{d}: prefixed recv failed: {e:?}"));
        assert_eq!(buf, seed, "{d}: prefixed round trip");
    }

    // Raw in raw mode: decoded == seed.
    let (mut server, client, _log) = teed_pair().await;
    {
        let (mut sink, _stream) = client.split();
        let seed2 = seed.clone();
        let heartbeat = HeartbeatState::default();
        let d = diag("mode-raw", 0, 0, &seed);
        let (r, buf) = run_case(d.clone(), async move {
            ws_send_sink_raw(&mut sink, &seed2)
                .await
                .expect("seed send");
            let mut buf = Vec::new();
            let r = ws_recv_raw_into_stream_observing(
                &mut server,
                MAX_WS_FRAME_SIZE,
                &mut buf,
                &heartbeat,
            )
            .await;
            (r, buf)
        })
        .await;
        r.unwrap_or_else(|e| panic!("{d}: raw recv failed: {e:?}"));
        assert_eq!(buf, seed, "{d}: raw round trip");
    }

    // Raw bytes read as prefixed: the first four seed bytes are the prefix.
    let (mut server, client, _log) = teed_pair().await;
    {
        let (mut sink, _stream) = client.split();
        let seed2 = seed.clone();
        let expected_declared = u32::from_be_bytes([seed[0], seed[1], seed[2], seed[3]]) as usize;
        let d = diag("mode-raw-as-prefixed", 0, 0, &seed);
        let result = run_case(d.clone(), async move {
            ws_send_sink_raw(&mut sink, &seed2)
                .await
                .expect("seed send");
            let mut buf = Vec::new();
            ws_recv_into_stream(&mut server, MAX_WS_FRAME_SIZE, &mut buf).await
        })
        .await;
        assert!(
            matches!(
                &result,
                Err(WsFrameError::LengthMismatch { declared, actual })
                    if *declared == expected_declared && *actual == SEED_LEN - 4
            ),
            "raw read as prefixed must be LengthMismatch with parsed prefix, got {result:?}; {d}"
        );
    }

    // Prefixed message read in raw mode: decoded == prefix || payload.
    let (mut server, client, _log) = teed_pair().await;
    {
        let (mut sink, _stream) = client.split();
        let seed2 = seed.clone();
        let heartbeat = HeartbeatState::default();
        let d = diag("mode-prefixed-as-raw", 0, 0, &seed);
        let (r, buf) = run_case(d.clone(), async move {
            ws_send_sink(&mut sink, &seed2).await.expect("seed send");
            let mut buf = Vec::new();
            let r = ws_recv_raw_into_stream_observing(
                &mut server,
                MAX_WS_FRAME_SIZE,
                &mut buf,
                &heartbeat,
            )
            .await;
            (r, buf)
        })
        .await;
        r.unwrap_or_else(|e| panic!("{d}: raw recv of prefixed message failed: {e:?}"));
        let mut expected = (SEED_LEN as u32).to_be_bytes().to_vec();
        expected.extend_from_slice(&seed);
        assert_eq!(buf, expected, "{d}: raw mode must see the inner prefix");
    }
}

/// Frame cap is enforced BEFORE any allocation: over-cap `ws_send_sink` /
/// `ws_send_sink_raw` return `TooLarge` synchronously with zero allocations
/// on the armed thread, and nothing is published to the sink.
#[tokio::test]
async fn send_cap_enforced_before_allocation() {
    // Fixed-seed PRNG payload, never a handcrafted filler pattern.
    let payload = Xorshift::new(MUTATION_SEED.wrapping_add(31)).bytes(MAX_WS_FRAME_SIZE + 1);

    let (server, client, log) = teed_pair().await;
    let (mut sink, _stream) = client.split();
    let owned = payload.clone();
    let d = diag("cap-send-sink", 0, 0, &payload);
    let result = run_case(d.clone(), async move {
        let armed = alloc::arm();
        let out = ws_send_sink(&mut sink, &owned).now_or_never();
        drop(armed);
        (out, alloc::count())
    })
    .await;
    assert!(
        matches!(&result.0, Some(Err(WsFrameError::TooLarge { actual, max }))
            if *actual == MAX_WS_FRAME_SIZE + 1 && *max == MAX_WS_FRAME_SIZE),
        "{d}: expected synchronous TooLarge, got {:?}",
        result.0
    );
    assert_eq!(result.1, 0, "{d}: cap check must not allocate");
    assert_eq!(
        log_snapshot(&log).len(),
        0,
        "{d}: nothing published on refusal"
    );
    drop(server);

    // Same property for the raw sender with PRNG bytes.
    let raw_payload = Xorshift::new(MUTATION_SEED.wrapping_add(11)).bytes(MAX_WS_FRAME_SIZE + 1);
    let (server, client, log) = teed_pair().await;
    let (mut sink, _stream) = client.split();
    let owned = raw_payload.clone();
    let d = diag("cap-send-raw", 0, 0, &raw_payload);
    let result = run_case(d.clone(), async move {
        let armed = alloc::arm();
        let out = ws_send_sink_raw(&mut sink, &owned).now_or_never();
        drop(armed);
        (out, alloc::count())
    })
    .await;
    assert!(
        matches!(&result.0, Some(Err(WsFrameError::TooLarge { .. }))),
        "{d}: expected synchronous TooLarge, got {:?}",
        result.0
    );
    assert_eq!(result.1, 0, "{d}: raw cap check must not allocate");
    assert_eq!(
        log_snapshot(&log).len(),
        0,
        "{d}: nothing published on refusal"
    );
    drop(server);
}

/// Receive-side cap is enforced BEFORE the copy into the caller buffer:
/// a consistent `[len][body]` message above the caller cap is `TooLarge`
/// with zero allocations on the armed thread, buffer untouched.
#[tokio::test]
async fn recv_cap_enforced_before_buffer_copy() {
    // Fixed-seed PRNG payload, captured from the crate's real prefixed
    // producer and parsed — never a handcrafted filler pattern.
    let payload = Xorshift::new(MUTATION_SEED.wrapping_add(41)).bytes(100);
    let wire = captured_prefixed_frame(&payload).await;
    let (header, _header_len, body) = parse_wire_frame(&wire);
    let d = diag("cap-recv-capture", 0, 0, &payload);
    assert!(
        header.mask.is_some(),
        "{d}: producer frame must be masked; wire={}",
        hex_head(&wire)
    );
    assert!(
        body.len() == payload.len() + 4,
        "{d}: captured body must carry [u32_be len][payload]; wire={}",
        hex_head(&wire)
    );
    let declared = u32::from_be_bytes([body[0], body[1], body[2], body[3]]) as usize;
    assert_eq!(
        declared,
        payload.len(),
        "{d}: captured prefix must declare the payload; wire={}",
        hex_head(&wire)
    );

    let owned = body.clone();
    let d = diag("cap-recv", 0, 0, &body);
    let result = run_case(d.clone(), async move {
        let mut buf = Vec::new();
        let mut iter = Box::pin(stream_iter(vec![Ok(Message::Binary(owned.into()))]));
        let armed = alloc::arm();
        let out = ws_recv_into_stream(&mut iter, 50, &mut buf).now_or_never();
        drop(armed);
        (out, alloc::count(), buf)
    })
    .await;
    assert!(
        matches!(&result.0, Some(Err(WsFrameError::TooLarge { actual, max }))
            if *actual == payload.len() && *max == 50),
        "{d}: expected TooLarge from caller cap, got {:?}",
        result.0
    );
    assert_eq!(result.1, 0, "{d}: recv cap check must not allocate");
    assert!(result.2.is_empty(), "{d}: no partial copy on refusal");
}

/// Inflated declared lengths, rewritten by PARSING the real inner header,
/// are refused with `LengthMismatch` carrying the parsed values.
#[tokio::test]
async fn inflated_declared_lengths_are_refused() {
    let payload_len = 64_usize;
    let seed = Xorshift::new(MUTATION_SEED.wrapping_add(23)).bytes(payload_len);
    let wire = captured_prefixed_frame(&seed).await;
    let (_header, _header_len, body) = parse_wire_frame(&wire);
    let declared = u32::from_be_bytes([body[0], body[1], body[2], body[3]]) as usize;
    let d = diag("inflated-capture", 0, 0, &seed);
    assert_eq!(
        declared,
        payload_len,
        "{d}: captured prefix must declare the payload; wire={}",
        hex_head(&wire)
    );

    let rewrites: [(&str, [u8; 4]); 3] = [
        ("zero", 0_u32.to_be_bytes()),
        ("one-above-buffer", (payload_len as u32 + 1).to_be_bytes()),
        ("u32-max", u32::MAX.to_be_bytes()),
    ];
    for (name, prefix) in rewrites {
        let mut owned = prefix.to_vec();
        owned.extend_from_slice(&body[4..]);
        let expected_declared = u32::from_be_bytes(prefix) as usize;
        let d = diag(&format!("inflated-{name}"), 0, 0, &owned);
        let result = run_case(d.clone(), async move {
            let mut buf = Vec::new();
            let mut iter = Box::pin(stream_iter(vec![Ok(Message::Binary(owned.into()))]));
            let r = ws_recv_into_stream(&mut iter, MAX_WS_FRAME_SIZE, &mut buf).now_or_never();
            (r, buf)
        })
        .await;
        assert!(
            matches!(
                &result.0,
                Some(Err(WsFrameError::LengthMismatch { declared, actual }))
                    if *declared == expected_declared && *actual == payload_len
            ),
            "{d}: expected LengthMismatch(declared={expected_declared}, actual={payload_len}), got {:?}",
            result.0
        );
        assert!(result.1.is_empty(), "{d}: no partial copy on refusal");
    }
}

/// Control frames with payloads above 125 bytes and fragmented control
/// frames are refused with typed errors (never accepted, never a hang).
#[tokio::test]
async fn oversized_and_fragmented_control_frames_are_refused() {
    let mut rng = Xorshift::new(MUTATION_SEED.wrapping_add(3));

    // Control payload of 126 bytes (>125): the encoder must refuse on write.
    let oversized = Xorshift::new(MUTATION_SEED.wrapping_add(37)).bytes(126);
    let (server, mut client, _log) = teed_pair().await;
    let d = diag("control-oversized-encode", 0, 0, &oversized);
    let result = run_case(d.clone(), async move {
        client.send(Message::Ping(oversized.into())).await
    })
    .await;
    assert!(
        result.is_err(),
        "{d}: oversized control frame must be refused by the encoder, got {result:?}"
    );
    drop(server);

    // Wire-level matrix: PING, PONG and CLOSE with payloads above 125
    // bytes and fragmented (FIN=0), all encoded by tungstenite's frame
    // encoder; the decoder must refuse each with a typed error.
    let controls = [
        (Control::Ping, "ping"),
        (Control::Pong, "pong"),
        (Control::Close, "close"),
    ];
    let shapes = [(126_usize, true, "oversized"), (8, false, "fragmented")];
    for (control, name) in controls {
        for (len, is_final, kind) in shapes {
            let wire = control_wire_frame(&mut rng, control, len, is_final);
            let d = diag(&format!("control-{name}-{kind}"), 0, 0, &wire);
            let (mut server, raw) = server_and_raw().await;
            write_raw_then_eof(raw, &wire).await;
            let outcome = run_case(d.clone(), async move {
                let mut buf = Vec::new();
                let r = ws_recv_into_stream(&mut server, MAX_WS_FRAME_SIZE, &mut buf).await;
                (r, buf)
            })
            .await;
            assert!(
                matches!(outcome.0, Err(WsFrameError::Io(_))),
                "{d}: control frame must be a typed refusal, got {:?}",
                outcome.0
            );
            assert!(
                outcome.1.is_empty(),
                "{d}: no partial copy on control refusal"
            );
        }
    }
}

/// A ping flood without data frames ends in the typed `ControlFlood`
/// error (cap constants: framing.rs MAX_CONTROL_FRAMES/MAX_CONTROL_BYTES).
#[tokio::test]
async fn control_frame_flood_is_bounded() {
    let mut rng = Xorshift::new(MUTATION_SEED.wrapping_add(5));
    let (mut server, raw) = server_and_raw().await;
    let heartbeat = HeartbeatState::default();

    // Write the flood from a task, keep the wire open.
    let flood = tokio::spawn(async move {
        let mut raw = raw;
        for _ in 0..70 {
            let frame = ping_wire_frame(&mut rng, 125, true);
            raw.write_all(&frame).await.expect("flood write");
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    });

    let d = diag("control-flood", 0, 0, &[]);
    let (result, buf) = run_case(d.clone(), async move {
        let mut buf = Vec::new();
        let r = ws_recv_into_stream_observing(&mut server, MAX_WS_FRAME_SIZE, &mut buf, &heartbeat)
            .await;
        (r, buf)
    })
    .await;
    assert!(
        matches!(result, Err(WsFrameError::ControlFlood { count, .. }) if count > 64),
        "{d}: expected ControlFlood above the 64-frame budget, got {result:?}"
    );
    assert!(buf.is_empty(), "{d}: no data frame leaked into the buffer");
    flood.abort();
}

/// The first client frame must be masked: a real frame re-encoded by
/// parsing its header and dropping the mask is refused with a typed error.
#[tokio::test]
async fn unmasked_first_frame_is_refused() {
    let seed = Xorshift::new(MUTATION_SEED.wrapping_add(13)).bytes(32);
    let d = diag("unmasked-first-frame", 0, 0, &seed);
    let masked = captured_prefixed_frame(&seed).await;
    let (header, _header_len, body) = parse_wire_frame(&masked);
    assert_eq!(
        body.len(),
        seed.len() + 4,
        "{d}: unmasked body must carry [u32_be len][seed]; wire={}",
        hex_head(&masked)
    );
    assert!(
        header.mask.is_some(),
        "{d}: producer frame must be masked; wire={}",
        hex_head(&masked)
    );

    let mut unmasked_header = header;
    unmasked_header.mask = None;
    let frame = Frame::from_payload(unmasked_header, body.into());
    let mut wire = Vec::new();
    frame.format(&mut wire).expect("re-encode unmasked");

    let (mut server, raw) = server_and_raw().await;
    write_raw_then_eof(raw, &wire).await;
    let d = diag("unmasked-first-frame", 0, 0, &wire);
    let result = run_case(d.clone(), async move {
        let mut buf = Vec::new();
        let r = ws_recv_into_stream(&mut server, MAX_WS_FRAME_SIZE, &mut buf).await;
        (r, buf)
    })
    .await;
    assert!(
        matches!(result.0, Err(WsFrameError::Io(_))),
        "{d}: unmasked client frame must be a typed refusal, got {:?}",
        result.0
    );
    assert!(result.1.is_empty(), "{d}: no partial copy on refusal");
}

/// A truncated real frame at EVERY byte boundary ends in a typed error
/// (EOF after the prefix) under the watchdog — never `Ok`, never a hang.
#[tokio::test]
async fn truncated_frame_at_every_byte_boundary_is_typed() {
    let seed = Xorshift::new(MUTATION_SEED.wrapping_add(17)).bytes(16);
    let wire = captured_prefixed_frame(&seed).await;
    let wire_len = wire.len();
    for cut in 0..wire_len {
        let prefix = wire[..cut].to_vec();
        let bytes: &[u8] = &prefix;
        let d = diag("truncation", cut, wire[cut], bytes);
        // Raw write + EOF half-close happen inside the watchdog: both are
        // awaits that belong to this case.
        let result = run_case(d.clone(), async move {
            let (mut server, raw) = server_and_raw().await;
            write_raw_then_eof(raw, &prefix).await;
            let mut buf = Vec::new();
            let r = ws_recv_into_stream(&mut server, MAX_WS_FRAME_SIZE, &mut buf).await;
            (r, buf)
        })
        .await;
        assert!(
            matches!(
                result.0,
                Err(WsFrameError::Io(_)) | Err(WsFrameError::PeerClose)
            ),
            "{d}: expected typed refusal on truncation, got {:?}",
            result.0
        );
        assert!(result.1.is_empty(), "{d}: no partial copy on truncation");
    }
}

/// One mutation body sent through the decoding path, respecting its
/// framing: the body is re-encoded with the PARSED seed header via
/// tungstenite's frame encoder and fed to the family's decoder.
async fn body_case(
    name: &str,
    offset: usize,
    byte: u8,
    header: FrameHeader,
    body: &[u8],
    prefixed_mode: bool,
) -> (Result<(), WsFrameError>, Vec<u8>) {
    let d = diag(name, offset, byte, body);
    let body = body.to_vec();
    // Encode, peer setup and raw write all happen inside the watchdog:
    // they contain awaits that belong to this case.
    run_case(d, async move {
        let wire = encode_wire_frame(
            &mut Xorshift::new(MUTATION_SEED.wrapping_add(29)),
            header,
            &body,
        );
        let (mut server, raw) = server_and_raw().await;
        write_raw_then_eof(raw, &wire).await;
        let mut buf = Vec::new();
        let r = if prefixed_mode {
            ws_recv_into_stream(&mut server, MAX_WS_FRAME_SIZE, &mut buf).await
        } else {
            let heartbeat = HeartbeatState::default();
            ws_recv_raw_into_stream_observing(&mut server, MAX_WS_FRAME_SIZE, &mut buf, &heartbeat)
                .await
        };
        (r, buf)
    })
    .await
}

/// Raw-mode round trip of one mutation input: send via `ws_send_sink_raw`,
/// receive via the raw decoder; returns the outcome and caller buffer.
async fn raw_round_trip(input: Vec<u8>) -> (Result<(), WsFrameError>, Vec<u8>) {
    let (mut server, mut client, _log) = teed_pair().await;
    let heartbeat = HeartbeatState::default();
    if let Err(e) = ws_send_sink_raw(&mut client, &input).await {
        return (Err(e), Vec::new());
    }
    let mut buf = Vec::new();
    let r = ws_recv_raw_into_stream_observing(&mut server, MAX_WS_FRAME_SIZE, &mut buf, &heartbeat)
        .await;
    (r, buf)
}

/// Mutations of EACH captured accept seed (both `ws_send_sink` and
/// `ws_send_sink_raw` producer outputs, parsed for their real framing):
/// EMPTY prefix and every proper prefix, and single-byte replacements by
/// 00/ff/7f/80 at every offset (skipping bytes that equal the replacement),
/// each re-encoded with the parsed header and asserted against its decoded
/// value or typed refusal. Pseudo-random byte strings additionally run in
/// RAW mode via `ws_send_sink_raw` round trips.
#[tokio::test]
async fn seed_mutations_keep_decoded_values_exact() {
    let payload = Xorshift::new(MUTATION_SEED).bytes(SEED_LEN);

    // Captured accept seeds from BOTH producers, parsed — never a payload
    // model and never hard-coded offsets.
    let prefixed_wire = captured_prefixed_frame(&payload).await;
    let (p_header, _p_header_len, p_body) = parse_wire_frame(&prefixed_wire);
    let p_declared = u32::from_be_bytes([p_body[0], p_body[1], p_body[2], p_body[3]]) as usize;
    let d = diag("mutation-prefixed-capture", 0, 0, &payload);
    assert_eq!(
        p_declared,
        SEED_LEN,
        "{d}: prefixed accept seed must declare the payload; wire={}",
        hex_head(&prefixed_wire)
    );
    let raw_wire = captured_raw_frame(&payload).await;
    let (r_header, _r_header_len, r_body) = parse_wire_frame(&raw_wire);
    let d = diag("mutation-raw-capture", 0, 0, &payload);
    assert_eq!(
        &r_body[..],
        &payload[..],
        "{d}: raw accept seed body must be the payload; wire={}",
        hex_head(&raw_wire)
    );

    let families = [
        ("prefixed", p_header, p_body, true),
        ("raw", r_header, r_body, false),
    ];
    for (name, header, body, prefixed_mode) in families {
        let payload_start = if prefixed_mode { 4 } else { 0 };

        // EMPTY prefix and every proper prefix of the accept seed.
        for cut in 0..body.len() {
            let d = diag(&format!("mutation-prefix-{name}"), cut, 0, &body[..cut]);
            let (r, buf) = body_case(
                &format!("mutation-prefix-{name}"),
                cut,
                0,
                header.clone(),
                &body[..cut],
                prefixed_mode,
            )
            .await;
            if !prefixed_mode {
                // RAW mode: proper prefixes (including the empty prefix)
                // ARE valid raw frames — the decoder accepts them and the
                // decoded value is exactly the prefix.
                r.unwrap_or_else(|e| panic!("{d}: raw prefix must decode, got error: {e:?}"));
                assert_eq!(
                    buf,
                    &body[..cut],
                    "{d}: raw decoded value must equal the prefix"
                );
            } else if cut < 4 {
                // Prefixed mode with a short prefix: typed LengthMismatch.
                assert!(
                    matches!(&r, Err(WsFrameError::LengthMismatch { .. })),
                    "{d}: short prefixed prefix must be typed LengthMismatch, got {r:?}"
                );
                assert!(buf.is_empty(), "{d}: no partial copy on refusal");
            } else {
                assert!(
                    matches!(
                        &r,
                        Err(WsFrameError::LengthMismatch { declared, actual })
                            if *declared == p_declared && *actual == cut - 4
                    ),
                    "{d}: expected LengthMismatch(declared={p_declared}, actual={}), got {r:?}",
                    cut - 4
                );
                assert!(buf.is_empty(), "{d}: no partial copy on refusal");
            }
        }

        // Single-byte replacement by 00/ff/7f/80 at every offset of the
        // accept seed; skip replacements equal to the existing byte.
        for offset in 0..body.len() {
            for byte in REPLACEMENT_BYTES {
                if body[offset] == byte {
                    continue;
                }
                let mut mutated = body.to_vec();
                mutated[offset] = byte;
                let expected = mutated[payload_start..].to_vec();
                let d = diag(&format!("mutation-replace-{name}"), offset, byte, &mutated);
                let (r, buf) = body_case(
                    &format!("mutation-replace-{name}"),
                    offset,
                    byte,
                    header.clone(),
                    &mutated,
                    prefixed_mode,
                )
                .await;
                if prefixed_mode && offset < 4 {
                    let declared =
                        u32::from_be_bytes([mutated[0], mutated[1], mutated[2], mutated[3]])
                            as usize;
                    assert!(
                        matches!(
                            &r,
                            Err(WsFrameError::LengthMismatch { declared: got, actual })
                                if *got == declared && *actual == body.len() - 4
                        ),
                        "{d}: expected LengthMismatch(declared={declared}, actual={}), got {r:?}",
                        body.len() - 4
                    );
                } else {
                    r.unwrap_or_else(|e| panic!("{d}: decode failed: {e:?}"));
                    assert_eq!(
                        buf, expected,
                        "{d}: decoded value must equal the mutated seed"
                    );
                }
            }
        }
    }

    // N pseudo-random byte strings (RAW mode via `ws_send_sink_raw`).
    let mut rng = Xorshift::new(RANDOM_SEED);
    for index in 0..RANDOM_CASES {
        let len = (rng.next_u64() as usize % (SEED_LEN + 1)) + 1;
        let input = rng.bytes(len);
        let expected = input.clone();
        let d = diag("mutation-random", index, 0, &input);
        let (r, buf) = run_case(d.clone(), async move { raw_round_trip(input).await }).await;
        r.unwrap_or_else(|e| panic!("{d}: send/recv failed: {e:?}"));
        assert_eq!(buf, expected, "{d}: decoded value must equal the input");
    }
}

/// A clean close leaves no retained payload: after a successful frame the
/// Close frame yields `PeerClose` and the PUBLIC caller buffer must carry
/// no retained payload after the close outcome. RED ORACLE: observed
/// production path `ws_recv_into_stream_inner` (src/framing.rs, the
/// `Message::Close` arm) returns `PeerClose` WITHOUT `buf.clear()`, so the
/// previous frame's payload is retained in the caller buffer.
#[tokio::test]
async fn clean_close_leaves_no_retained_buffer() {
    let seed = Xorshift::new(MUTATION_SEED.wrapping_add(19)).bytes(24);
    let data_wire = captured_prefixed_frame(&seed).await;
    let close_header = FrameHeader {
        is_final: true,
        opcode: OpCode::Control(Control::Close),
        ..binary_header()
    };
    let close_wire = encode_wire_frame(&mut Xorshift::new(MUTATION_SEED), close_header, &[]);

    let (mut server, mut raw) = server_and_raw().await;
    raw.write_all(&data_wire).await.expect("data write");
    raw.write_all(&close_wire).await.expect("close write");
    raw.shutdown().await.expect("eof");

    let d = diag("clean-close", 0, 0, &seed);
    let (first, terminal, snapshot, after) = run_case(d.clone(), async move {
        let mut buf = Vec::new();
        let first = ws_recv_into_stream(&mut server, MAX_WS_FRAME_SIZE, &mut buf).await;
        let snapshot = buf.clone();
        let terminal = ws_recv_into_stream(&mut server, MAX_WS_FRAME_SIZE, &mut buf).await;
        (first, terminal, snapshot, buf)
    })
    .await;
    first.unwrap_or_else(|e| panic!("{d}: first frame decode failed: {e:?}"));
    assert_eq!(snapshot, seed, "{d}: first frame decoded value");
    assert!(
        matches!(terminal, Err(WsFrameError::PeerClose)),
        "{d}: clean close must surface PeerClose, got {terminal:?}"
    );
    assert!(
        after.is_empty(),
        "{d}: clean close must leave NO retained payload in the caller buffer, retained={}",
        hex_head(&after)
    );
}
