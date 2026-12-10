//! Legacy / mixed-codec compatibility probes (issue #354, design
//! `docs/dev-artifacts/design/wire-keyword-dictionary.md` and
//! `docs/guide-docs/client-server-protocol-spec/WIRE_BODY_CODEC.md`): the
//! compatibility window in which the dual server accepts BOTH the named and
//! the numeric body while the client default stays named.
//!
//! All legs boot the real server through `crate::common::boot` and drive the
//! NATIVE decode point over a raw socket (`crate::numeric::native_wire::
//! RawNative`), so the exact request body bytes and the exact reply bytes are
//! asserted — decoded payload, not only status:
//!
//! - [`legacy_named_reply`]: captured old named Ping receives its exact named Pong
//!   on the dual server, including its native response envelope.
//! - [`mixed_codec_one_connection`]: named and numeric operations interleaved
//!   over ONE native connection never leak a codec from one message to the
//!   next (the complete inner body is classified once per message; no codec
//!   is borrowed from a handshake).
//! - [`named_refusal`]: the separate numeric-strict decoder refuses those
//!   captured named bytes; the dual-mode positive controls remain independent.
//! - [`numeric_error_code`]: a numeric request gets a numeric reply, and its
//!   ERROR reply's design-classified code is asserted.
//!
//! Only what the real server does is asserted: nothing here claims a
//! universal client error for an old server. A failing leg is a real finding:
//! no weakened assertions, no ignores, no per-test codec retry.

mod fixture;
mod legacy_named_reply;
mod mixed_codec_one_connection;
mod named_refusal;
mod numeric_error_code;
