//! Server-side version dispatch for the auth handshake protocol AND the
//! application-layer query language.
//!
//! Two independent version axes:
//!
//! - **Handshake protocol version** (`u8`) — carried in `auth_init.version`.
//!   Bumped when the SCRAM-Argon2id wire shape changes (new fields in
//!   `auth_init`/`challenge`/`auth_ok`, new binding-mode tag, etc.). The
//!   client refuses to talk to a server that does not support its requested
//!   version, and the server rejects non-v2 versions before user lookup or
//!   any Argon2id work.
//!
//! - **Query language version** (`u32`) — carried as `query_version` in
//!   `DbRequest::Execute`. Bumped when the [`shamir_db::query::batch`]
//!   schema gains incompatible fields or removes existing ones. The handler
//!   rejects unknown versions before invoking `ShamirDb::execute` so a
//!   future-version client gets a typed error rather than a confusing
//!   "missing field" deserialization failure.
//!
//! Both lists are hardcoded — there is no run-time configuration to relax
//! them. Adding a new version means a code change here.

use thiserror::Error;

/// The current server supports only handshake protocol v2.
/// A new version is added here only when its wire format is implemented.
pub const SUPPORTED_HANDSHAKE_PROTO_VERSIONS: &[u8] = &[2];
/// The only handshake protocol version this server accepts.
pub const CURRENT_HANDSHAKE_PROTO_VERSION: u8 = 2;

/// Hardcoded list of query-language versions this server understands.
///
/// `u32` rather than `u8` because the query-language version is much more
/// likely to evolve than the wire-level handshake — easier to bump for a
/// long time without overflowing.
pub const SUPPORTED_QUERY_LANG_VERSIONS: &[u32] = &[5];

/// The query-language version the server prefers to advertise.
pub const CURRENT_QUERY_LANG_VERSION: u32 = shamir_query_types::wire::CURRENT_QUERY_LANG_VERSION;

/// The query-language range this server announces in every session grant:
/// the smallest and the largest supported major. Single source of truth
/// for both the stream grants and the REST grant.
#[inline]
pub fn query_version_range() -> (u8, u8) {
    assert!(
        !SUPPORTED_QUERY_LANG_VERSIONS.is_empty(),
        "supported query-language versions must not be empty"
    );
    let min = SUPPORTED_QUERY_LANG_VERSIONS
        .iter()
        .copied()
        .min()
        .expect("supported query-language versions must not be empty");
    (
        u8::try_from(min).expect("query version fits u8"),
        u8::try_from(CURRENT_QUERY_LANG_VERSION).expect("query version fits u8"),
    )
}

/// Version-mismatch error.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum VersionError {
    /// Client asked for a handshake-protocol version this server does not
    /// implement.
    #[error(
        "handshake_protocol_version: client requested {requested}, server supports {supported:?}"
    )]
    UnsupportedHandshake {
        requested: u8,
        supported: &'static [u8],
    },
    /// Client asked for a query-language version this server does not
    /// implement. As of query-language v5 (field-ID wire) the server gate is
    /// `&[5]` only: v4 and older are REJECTED (the named grammar is retired —
    /// `BatchRequest` now carries a mandatory `scopes` fence and no
    /// `result_encoding`, so older versions cannot be interpreted safely).
    #[error("query_lang_version: client requested {requested}, server supports {supported:?}")]
    UnsupportedQueryLang {
        requested: u32,
        supported: &'static [u32],
    },
}

/// Reject any handshake-protocol version not in
/// [`SUPPORTED_HANDSHAKE_PROTO_VERSIONS`].
///
/// MUST be called BEFORE any Argon2id work — version mismatch is a fast
/// reject path, not an authentication-time decision.
#[inline]
pub fn check_handshake_proto(version: u8) -> Result<(), VersionError> {
    if SUPPORTED_HANDSHAKE_PROTO_VERSIONS.contains(&version) {
        Ok(())
    } else {
        Err(VersionError::UnsupportedHandshake {
            requested: version,
            supported: SUPPORTED_HANDSHAKE_PROTO_VERSIONS,
        })
    }
}

/// Reject any query-language version not in
/// [`SUPPORTED_QUERY_LANG_VERSIONS`].
#[inline]
pub fn check_query_lang(version: u32) -> Result<(), VersionError> {
    if SUPPORTED_QUERY_LANG_VERSIONS.contains(&version) {
        Ok(())
    } else {
        Err(VersionError::UnsupportedQueryLang {
            requested: version,
            supported: SUPPORTED_QUERY_LANG_VERSIONS,
        })
    }
}
