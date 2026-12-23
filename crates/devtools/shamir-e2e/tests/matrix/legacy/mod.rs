//! Named-wire refusal probes (issue #354, design
//! `docs/dev-artifacts/design/wire-keyword-dictionary.md` and
//! `docs/guide-docs/client-server-protocol-spec/WIRE_BODY_CODEC.md`): the
//! server admits the numeric grammar only.
//!
//! All legs boot the real server through `crate::common::boot` and drive the
//! NATIVE decode point over a raw socket (`crate::numeric::native_wire::
//! RawNative`), so the exact request body bytes and the exact reply bytes are
//! asserted — decoded payload, not only status:
//!
//! - [`legacy_named_reply`]: a captured old named Ping is refused with a
//!   numeric error inside the positional response envelope.
//! - [`mixed_codec_one_connection`]: refused named bodies and numeric
//!   operations interleaved over ONE native connection never affect each
//!   other.
//! - [`named_refusal`]: the request decoder refuses those captured named
//!   bytes and accepts the numeric Ping.
//! - [`numeric_error_code`]: a numeric request gets a numeric reply, and its
//!   ERROR reply's design-classified code is asserted.
//!
//! Only what the real server does is asserted: nothing here claims a
//! universal client error for an old server. A failing leg is a real finding:
//! no weakened assertions, no ignores, no per-test retry.

mod fixture;
mod legacy_named_reply;
mod mixed_codec_one_connection;
mod named_refusal;
mod numeric_error_code;
