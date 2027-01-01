//! `DbRequest` / `DbResponse` — the application-layer payload of
//! `RequestEnvelope.req` / `ResponseEnvelope.res` after the SCRAM
//! handshake completes.

use serde::{Deserialize, Serialize};

use crate::batch::options::deserialize_optional_field;
use crate::wire::codec::WireCodec;

use crate::admin::observe::{ReadAuditReply, ReadLogReply, ServerMetricsReply};
use crate::admin::{ActivityPage, CancelOutcome, ShapeStatsPage};
use crate::auth::auth_key::{AuthKeyAlgorithm, AuthKeyView};

use crate::batch::{
    BatchRequest, BatchResponse, IsolationLevel, TransactionInfo, VisibilityState, VisibilityWait,
};
pub use crate::durability::{
    OperatorStatus, StatusReplication, StatusRepository, StatusRole, StatusStampOutcome, StatusWal,
};
use crate::read::{QueryRecord, QueryResult, ReadQuery, ScopeTable};
use crate::wire::repl::{ReplRequest, ReplResponse};
use crate::wire::scalars::change_password_secrets::ChangePasswordSecrets;
use crate::wire::scalars::cursor_id::CursorId;
use shamir_types::types::record_id::RecordId;

/// Current query-language version. Bumped when the on-the-wire
/// `BatchRequest` schema changes incompatibly. The server keeps a
/// hardcoded supported list (`SUPPORTED_QUERY_LANG_VERSIONS`) and
/// rejects unknown versions before invoking the DB layer.
///
/// v2: server now supports MessagePack id-keyed write/read pass-through.
/// Advertised to the client via `WireAuthOk.server_query_version` /
/// `WireResumeOkWire.server_query_version`; clients opt in only when
/// they see `server_query_version >= 2`.
/// v3: committed outcomes require explicit visibility metadata and opt-in.
/// v4: request options are typed (`durability: buffered|synced` enum, NEW
/// `index_visibility: sync|async` replacing the old
/// `durability: "async_index"` string, `isolation` strict enum); unknown
/// request-tree keys are rejected, except compatibility-preserved
/// shared storage/response types and open user-data maps; v3 and older are
/// rejected by the server.
/// v5: request-side field-ID/scope grammar AND the flat typed error response —
/// `DbResponse` numeric encoding is now hand-written (FW-3, FK1 §A.15) with
/// fixed external-enum field IDs per variant: `0` Pong, `1` VisibilityObserved,
/// `2` AsOfVisibilityTimeout, `3` Batch, `4` UserCreated, `5` SuperuserSet, `6`
/// ReplicatorSet, `7`–`10` reserved tombstones (retired token responses —
/// must never be reused), `11` ActivityPage, `12` ShapeStatsPage, `13`
/// ShapeStatsReset, `14` Error, `15` TxOpened, `16` TxBatch, `17` TxCommitted,
/// `18` TxRolledBack, `19` Repl, `20` ChangePasswordChallenge, `21`
/// ChangePasswordOk, `22` CursorPage, `23` CursorClosed, `24` DdlOpStatus, `25`
/// CancelOutcome, `26` Status, `27` Record, `28`–`31` auth keys, `32`
/// SessionsEnded, `33` RestSessionOpened, `34` RestNoncesIssued, `35` ReadLog,
/// `36` ReadAudit, `37` ServerMetrics; `Error` is flat `{14: <WireFault>}`.
pub const CURRENT_QUERY_LANG_VERSION: u32 = 5;

fn deserialize_tx_isolation<'de, D>(deserializer: D) -> Result<Option<IsolationLevel>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    deserialize_optional_field(deserializer, "isolation")
}
fn default_query_version() -> u32 {
    // Missing version is legacy, never an implicit opt-in to v3.
    0
}

/// Application-layer DB request (msgpack-encoded payload of
/// `RequestEnvelope.req`).
///
/// `ChangePasswordVerify`'s secret material lives in
/// [`ChangePasswordSecrets`], whose manual `Debug` redacts every byte
/// field — so the derived `Debug` here is safe for logging on every
/// variant.
#[derive(Debug, Clone, WireCodec)]
#[rustfmt::skip]
#[serde(deny_unknown_fields)]
#[wire_codec(crate = "crate", explicit_ids, reserved(13, 14, 15, 16))]
#[allow(clippy::large_enum_variant)] // dispatch enum: rarely on the stack; mirrors BatchOp::Read(ReadQuery)
#[non_exhaustive]
pub enum DbRequest {
    /// Health check — no DB lookup, no version negotiation.
    #[wire_codec(id = 0)] Ping,
    /// Read-only settlement observation; positions belong to this repository.
    #[wire_codec(id = 1)] WaitForVisibility {
        #[serde(default = "default_query_version")]
        query_version: u32,
        db: String,
        repo: String,
        version: u64,
        visibility_wait: VisibilityWait,
    },
    /// Execute a [`BatchRequest`] against the named database. The batch
    /// payload is forwarded verbatim to `ShamirDb::execute`; the full
    /// [`BatchResponse`] (records, stats, pagination, plan, transaction
    /// info) is returned to the client.
    #[wire_codec(id = 2)] Execute {
        /// Query-language version. Omission is legacy version 0.
        #[serde(default = "default_query_version")]
        query_version: u32,
        /// Target database name.
        db: String,
        /// Batch payload — see [`crate::batch::BatchRequest`].
        batch: BatchRequest,
    },
    /// Create a SCRAM-authenticatable user (the kind that can log in
    /// over the wire). Distinct from `BatchOp::CreateUser` (DB-level
    /// user for table permissions). Server runs Argon2id with its
    /// configured KDF defaults and writes the record to the durable
    /// user directory. Requires superuser session AND an HMAC
    /// confirmation tag (same "did-you-mean-it" mechanism as
    /// `SetSuperuser` and destructive `BatchOp`s, task #604 — gated
    /// inline in `create_scram_user`'s handler since this is a
    /// top-level `DbRequest`, not a `BatchOp`).
    #[wire_codec(id = 3)] CreateScramUser {
        /// Username (will be NFC + UsernameCaseMapped normalised on
        /// the server write path).
        name: String,
        /// Plaintext password. Hashed server-side; the server wraps the
        /// revealed cleartext in `Zeroizing<Vec<u8>>` before deriving keys
        /// so it is zeroized on drop. Wire-level the value is still a
        /// plain string (`SecretString`'s `Serialize`/`Deserialize` are a
        /// transparent pass-through — the on-the-wire shape is unchanged),
        /// but the deserialized field itself is now `SecretString` so it
        /// can no longer leak through `Debug`/logging before the
        /// server-side `Zeroizing` wrap happens.
        password: crate::auth::SecretString,
        /// Roles to grant. Other strings are opaque to the protocol
        /// (RBAC is app-defined). NOTE (task #557): the literal
        /// `"superuser"` string is RESERVED at the directory write boundary
        /// — supplying it here surfaces a `query`-class error from the
        /// server. Use [`DbRequest::SetSuperuser`] to grant admin powers.
        #[serde(default)]
        roles: Vec<String>,
        /// Hex-encoded HMAC-SHA256 tag over the canonical form — always
        /// required (unconditional, symmetric with `SetSuperuser`'s gate;
        /// task #604).
        hmac: Option<String>,
    },

    // --- Phase B: interactive (multi-call) transactions ---
    /// Open an interactive transaction scoped to a single `repo`. The server
    /// mints an opaque `tx_handle`, opens an MVCC snapshot, and parks the
    /// live transaction bound to this session. Subsequent `TxExecute`s run
    /// against it until `TxCommit`/`TxRollback`. Cross-repo transactions stay
    /// out of scope (one repo per handle).
    #[wire_codec(id = 4)] TxBegin {
        /// Query-language version. Omission is legacy version 0.
        #[serde(default = "default_query_version")]
        query_version: u32,
        /// Target database name.
        db: String,
        /// The single repo the transaction is scoped to.
        repo: String,
        /// Isolation level (typed enum, v4) — same vocabulary as
        /// [`crate::batch::BatchRequest::isolation`].
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "deserialize_tx_isolation"
        )]
        isolation: Option<IsolationLevel>,
    },
    /// Run a batch inside an already-open interactive transaction. The tx is
    /// NOT committed — state accumulates in the parked transaction. The
    /// batch's `transactional` flag is ignored here (the handle already
    /// establishes tx mode).
    #[wire_codec(id = 5)] TxExecute {
        /// Query-language version. Omission is legacy version 0.
        #[serde(default = "default_query_version")]
        query_version: u32,
        /// Target database name (must match the handle's pinned db).
        db: String,
        /// The handle minted by [`DbRequest::TxBegin`].
        tx_handle: u64,
        /// Batch payload — see [`crate::batch::BatchRequest`].
        batch: BatchRequest,
    },
    /// Commit an open interactive transaction (runs the full commit
    /// pipeline). The reply carries the [`TransactionInfo`].
    #[wire_codec(id = 6)] TxCommit {
        /// Explicit v3 opt-in; omission is rejected as a legacy request.
        #[serde(default = "default_query_version")]
        query_version: u32,
        /// Commit acknowledgement override (contract only in VIS-1).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        visibility_wait: Option<VisibilityWait>,
        /// Target database name.
        db: String,
        /// The handle to commit.
        tx_handle: u64,
    },
    /// Roll back (abort) an open interactive transaction. Drops the parked
    /// transaction — RAII rollback, no storage side effects.
    #[wire_codec(id = 7)] TxRollback {
        /// Target database name.
        db: String,
        /// The handle to roll back.
        tx_handle: u64,
    },
    /// Privileged replication request (leader-facing). Carries the
    /// independently-versioned replication sub-protocol (REPLICATION §5,
    /// PR5) — keeps the client `DbRequest` surface flat while letting
    /// replication evolve without bumping the query-language version.
    /// R0: only `Hello` + `Pull` (§5.3).
    #[wire_codec(id = 8)] Repl(ReplRequest),

    /// Step 1 of `changePassword` (spec §12.5): the caller's own session
    /// requests a fresh server-side challenge (`server_nonce_cp`) bound to
    /// its own `session_id`. No permission gate beyond "you hold a valid
    /// session" — the caller can only ever change their own password
    /// (proven by the SCRAM proof-of-old-password in
    /// [`DbRequest::ChangePasswordVerify`]), so there is nothing extra to
    /// authorize here.
    #[wire_codec(id = 9)] ChangePasswordChallenge {
        /// Client-supplied per-request CSPRNG nonce (anti-replay).
        #[serde(with = "serde_bytes")]
        client_nonce_cp: Vec<u8>,
    },
    /// Step 2 of `changePassword` (spec §12.5): submit the SCRAM proof
    /// recovered from the OLD password plus the NEW credential material
    /// (already derived client-side, persisted verbatim) and the mandatory
    /// [`ActiveKeysChoice`](crate::wire::ActiveKeysChoice). On success the
    /// server persists the credentials and the choice atomically, bumps
    /// `tickets_invalid_before_ns`, and ends every session of this user
    /// (spec §12.5.3).
    #[wire_codec(id = 10)] ChangePasswordVerify(ChangePasswordSecrets),

    /// Grant or revoke superuser status on an existing SCRAM-directory
    /// account. Requires an already-superuser session AND an HMAC
    /// confirmation tag (same "did-you-mean-it" mechanism as destructive
    /// BatchOps, tasks #542/#551/#554 — see `check_destructive_hmacs`'s
    /// doc comment for the pattern this mirrors; this op is gated inline
    /// in its own handler rather than through that BatchOp-shaped
    /// function, since `SetSuperuser` is a top-level `DbRequest`, not a
    /// `BatchOp` inside a batch).
    ///
    /// NOT a `BatchOp` because `BatchOp`s dispatch through `shamir-db`'s
    /// engine, which has no handle to `shamir-server`'s real
    /// `FjallUserDirectory` (that bridge is task #559's `UserAdminPort`,
    /// not yet built). Mirrors `CreateScramUser`'s top-level shape.
    #[wire_codec(id = 11)] SetSuperuser {
        /// Target username.
        user: String,
        /// `true` to grant, `false` to revoke.
        on: bool,
        /// Hex-encoded HMAC-SHA256 tag over the canonical form — always
        /// required (unconditional, unlike `CreateFunctionOp`'s
        /// `security`/`secret_grants` fields).
        hmac: Option<String>,
    },

    /// Grant or revoke replication API access on an existing SCRAM-directory
    /// account (task #621 — mirrors SetSuperuser's shape/gate exactly, no
    /// last-remaining guard). Requires an already-superuser session AND an
    /// HMAC confirmation tag.
    #[wire_codec(id = 12)] SetReplicator {
        /// Target username.
        user: String,
        /// `true` to grant, `false` to revoke.
        on: bool,
        /// Hex-encoded HMAC-SHA256 tag over the canonical form — always
        /// required (unconditional, mirrors `SetSuperuser`'s gate).
        hmac: Option<String>,
    },

    // --- FG-5a: server-side result cursors (wire protocol only; the
    // engine/session state that actually backs these lands in FG-5b — see
    // `docs/guide-docs/client-server-protocol-spec/CURSORS.md`) ---
    /// Open a server-side cursor over a read query and return its first
    /// page. The server mints an opaque [`CursorId`] and parks cursor state
    /// (an MVCC as_of snapshot + scan position) bound to the session —
    /// FG-5b. `page_size` bounds how many records come back per page
    /// (this call's page AND every subsequent `FetchNext`'s default,
    /// though `FetchNext` may request a different size per call).
    #[wire_codec(id = 17)] CreateCursor {
        /// Query-language version. Omission is legacy version 0.
        #[serde(default = "default_query_version")]
        query_version: u32,
        /// Target database name.
        db: String,
        /// The read query the cursor scans — same [`ReadQuery`] shape a
        /// batch `Read` op uses.
        query: ReadQuery,
        /// Maximum records returned per page (this call's page, and the
        /// default for subsequent `FetchNext` calls that omit an override).
        page_size: u32,
        /// Scope fence (field-ID wire §14): the repositories this read
        /// may touch. Mandatory (no default) at v5; the server requires
        /// it to declare exactly this variant's single target repo.
        #[serde(with = "scope_table_wire")]
        scopes: Vec<ScopeTable>,
    },
    /// Fetch the next page from an already-open cursor.
    ///
    /// `page_size` may differ from the value used at `CreateCursor` time or
    /// any prior `FetchNext` — client-controlled per-call backpressure.
    #[wire_codec(id = 18)] FetchNext {
        /// The cursor minted by [`DbRequest::CreateCursor`].
        cursor_id: CursorId,
        /// `Some(n)` requests `n` records for THIS page (client-controlled
        /// per-call backpressure, same as before). `None` (an omitted field
        /// on the wire — msgpack's normal "missing key" semantics for an
        /// `Option`) falls back to the cursor's stored `CreateCursor`-time
        /// default (`Cursor::default_page_size`).
        #[serde(default)]
        page_size: Option<u32>,
    },
    /// Explicitly close (cancel) an open cursor, releasing its server-side
    /// state early (idle-timeout eviction is the implicit counterpart,
    /// FG-5b).
    ///
    /// Idempotent: canceling an already-closed or unknown cursor id is NOT
    /// an error — the server replies with
    /// [`DbResponse::CursorClosed`] either way.
    #[wire_codec(id = 19)] CancelCursor {
        /// The cursor to close.
        cursor_id: CursorId,
    },
    /// Poll the status of a DDL operation by its operation ID.
    ///
    /// Returns the current `DdlOpStatus` for the given `op_id`, or `None`
    /// if the operation is unknown (GC'd, never existed, or a pre-RFC op).
    /// This is the mechanism that allows a client to learn whether a
    /// crashed-and-recovered DDL op actually completed.
    #[wire_codec(id = 20)] GetDdlOpStatus {
        /// Target database name.
        db: String,
        /// Target repository name.
        repo: String,
        /// Target table name (the table on which the DDL op ran).
        table: String,
        /// The operation ID to query (from `QueryResult::op_id`).
        op_id: String,
    },

    /// Read-only operator status observation (admin-shell PR3, P1).
    ///
    /// Carries no parameters: the reply ([`DbResponse::Status`])
    /// describes the whole server. The observed format epoch and stamp
    /// outcome were captured BY THE LAUNCHER AT BOOT via the on-disk
    /// stamp `inspect` while the boot lock was held — never re-read
    /// from disk at request time. Requires a superuser-class session;
    /// a token session never reaches it (the token perimeter denies
    /// it with `token_request_denied`).
    #[wire_codec(id = 21)] Status,

    /// Typed exact-key point read (admin-shell PR3, P2). NOT a
    /// `BatchOp`: no cursor is created and no cursor path is engaged.
    /// The server applies `Database` `Read` THEN `Table` `Read` ACLs
    /// (ancestor check before any lookup), the same repository
    /// quarantine as the batch path, a typed-key size cap and the
    /// existing result-size / in-flight response controls. `key` is a
    /// `RecordId` (fixed 16-byte msgpack `bin` on the wire); a
    /// malformed key or a missing record is a typed refusal, not a
    /// panic and not a scan. Replies [`DbResponse::Record`].
    #[wire_codec(id = 22)] GetRecord {
        /// Target database name.
        db: String,
        /// Target repository name.
        repo: String,
        /// Target table name.
        table: String,
        /// Exact record key (base58-decoded 16-byte id, fixed
        /// 16-byte msgpack `bin` on the wire — see the
        /// `record_id_wire` codec module below).
        #[serde(with = "record_id_wire")]
        key: RecordId,
        /// Scope fence (field-ID wire §14): the repositories this read
        /// may touch. Mandatory (no default) at v5; the server requires
        /// it to declare exactly this variant's single target repo
        /// (`repo` above).
        #[serde(with = "scope_table_wire")]
        scopes: Vec<ScopeTable>,
    },
    /// List administerable auth keys; replies [`DbResponse::AuthKeysListed`].
    #[wire_codec(id = 28)] ListAuthKeys {
        /// Optional target username resolved by the server directory.
        for_user: Option<String>,
    },
    /// Begin key enrollment; replies [`DbResponse::AuthKeyEnrollmentChallenge`].
    #[wire_codec(id = 29)] BeginAuthKeyEnrollment {
        /// Optional target username resolved by the server directory.
        for_user: Option<String>,
        /// The key's signature algorithm.
        algorithm: AuthKeyAlgorithm,
        /// The raw public-key bytes (msgpack `bin` on the wire).
        #[serde(with = "serde_bytes")] public_key: Vec<u8>,
        /// Caller-supplied display label.
        label: String },
    /// Complete an enrollment; replies [`DbResponse::AuthKeyAdded`].
    #[wire_codec(id = 30)] AddAuthKey {
        /// Optional target username resolved by the server directory.
        for_user: Option<String>,
        /// The challenge id issued by the enrollment begin step.
        challenge_id: String,
        /// The raw public-key bytes (msgpack `bin` on the wire).
        #[serde(with = "serde_bytes")] public_key: Vec<u8>,
        /// The new key's signature over the enrollment transcript (`bin`).
        #[serde(with = "serde_bytes")] signature: Vec<u8> },
    /// Revoke an auth key; replies [`DbResponse::AuthKeyRevoked`].
    #[wire_codec(id = 31)] RevokeAuthKey {
        /// Optional target username resolved by the server directory.
        for_user: Option<String>,
        /// The key identifier to revoke.
        kid: String },
    /// End the caller's own session family; replies [`DbResponse::SessionsEnded`]
    /// and the server then closes the connection.
    #[wire_codec(id = 32)] Logout {
        /// Also end every other session of the caller's user.
        other_sessions: bool },
    /// Superuser: end a user's sessions; replies [`DbResponse::SessionsEnded`].
    #[wire_codec(id = 33)] KickSessions {
        /// Target username.
        user: String,
        /// One session, by its `ListActivity` session handle; `None` ends all.
        session: Option<u64>,
        /// Hex-encoded HMAC-SHA256 tag over the canonical form, always required.
        hmac: Option<String>,
    },
    /// Open the REST session of this connection's session family; replies
    /// [`DbResponse::RestSessionOpened`]. Refused over REST itself.
    #[wire_codec(id = 34)] OpenRestSession {
        /// The HTTPS authority (`host[:port]`) the client will dial; it must
        /// be the configured one.
        authority: String },
    /// Issue one-use nonces for that REST session; replies
    /// [`DbResponse::RestNoncesIssued`]. Refused over REST itself.
    #[wire_codec(id = 35)] IssueRestNonces {
        /// Nonces wanted, 1..=32; fewer are issued when fewer slots are free.
        count: u32 },
}

/// Fixed 16-byte msgpack `bin` codec for [`RecordId`] on the wire.
///
/// Deliberately does NOT use `RecordId`'s own `Deserialize`: that impl
/// binds `&[u8]` (borrowed), which fails when the msgpack decoder
/// buffers content, and it does not use `serde_bytes::ByteArray<16>`
/// either: its visitor also accepts integer arrays via `visit_seq`, and
/// rmp-serde's `deserialize_bytes` (`allow_bytes = false`) can route
/// BIN payloads there. GetRecord's `key` is strictly BIN16 on the wire.
///
/// Serialization emits the 16 bytes as msgpack `bin` via
/// `serde_bytes::ByteArray`. Deserialization uses `deserialize_any`
/// (pinned rmp-serde: `allow_bytes = true`, so msgpack BIN routes to
/// `visit_bytes` and STR to `visit_str`) with a visitor implementing
/// ONLY the byte visits, each requiring EXACTLY 16 bytes; string and
/// sequence inputs are rejected by the visitor's default impls.
///
/// Private on purpose: the `serde(with = "record_id_wire")` attribute
/// resolves the path inside this module, so no external caller can ever
/// need it (admin-shell PR3 review: minimal visibility).
///
/// Marker provenance: rmp-serde's `deserialize_any` cannot distinguish a
/// genuine BIN marker from an invalid-UTF-8 STR (both route to the bytes
/// callbacks), so the raw marker type is enforced earlier, on the raw
/// bytes, by the numeric preflight walker (`wire::preflight::numeric_caps`
/// refuses anything but bin-8 (`0xc4`) with exactly 16 payload bytes at
/// `GetRecord.key`). This visitor keeps the length/type-shape rejection
/// (STR, integer arrays, wrong widths) and the numeric decode stays
/// authoritative for everything else.
mod record_id_wire {
    use super::RecordId;
    use serde_bytes::Serialize;

    /// Serialize the id as msgpack `bin` (16 bytes).
    pub(super) fn serialize<S: serde::Serializer>(id: &RecordId, s: S) -> Result<S::Ok, S::Error> {
        serde_bytes::ByteArray::new(id.0).serialize(s)
    }

    /// Deserialize from msgpack `bin`, requiring EXACTLY 16 bytes and
    /// rejecting STR / integer-array encodings outright.
    pub(super) fn deserialize<'de, D: serde::Deserializer<'de>>(
        d: D,
    ) -> Result<RecordId, D::Error> {
        struct RecordIdVisitor;

        impl<'de> serde::de::Visitor<'de> for RecordIdVisitor {
            type Value = RecordId;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a 16-byte msgpack bin record id")
            }

            fn visit_bytes<E: serde::de::Error>(self, v: &[u8]) -> Result<Self::Value, E> {
                if v.len() != 16 {
                    return Err(E::invalid_length(v.len(), &"exactly 16 bytes"));
                }
                let mut arr = [0u8; 16];
                arr.copy_from_slice(v);
                Ok(RecordId(arr))
            }

            fn visit_borrowed_bytes<E: serde::de::Error>(
                self,
                v: &'de [u8],
            ) -> Result<Self::Value, E> {
                self.visit_bytes(v)
            }

            fn visit_byte_buf<E: serde::de::Error>(self, v: Vec<u8>) -> Result<Self::Value, E> {
                self.visit_bytes(&v)
            }
        }

        d.deserialize_any(RecordIdVisitor)
    }
}

/// Field-ID wire §14 codec for the `scopes` fence: an outer array whose
/// entries are exact 2-tuples `[repo: str, incarnation: bin16]`.
///
/// The incarnation is emitted and accepted ONLY as msgpack `bin` of
/// exactly 16 bytes — never as an integer array (`visit_seq` is not
/// implemented for it). The raw BIN16 marker itself is enforced by the
/// numeric preflight walker (`wire::preflight::numeric_caps`, FK1 §A.4:
/// exact `bin 8` marker, exactly 16 payload bytes), since rmp-serde's
/// `deserialize_any` routes invalid-UTF-8 STR fallbacks to the same bytes
/// callbacks as a genuine BIN. Private as [`record_id_wire`].
mod scope_table_wire {
    use super::ScopeTable;
    use serde::ser::SerializeSeq;

    /// Outer seq; each entry serializes via the 2-tuple `(repo, Bytes)`,
    /// so the incarnation is msgpack `bin` (serde_bytes emits `bin`).
    pub(super) fn serialize<S: serde::Serializer>(
        scopes: &[ScopeTable],
        s: S,
    ) -> Result<S::Ok, S::Error> {
        let mut seq = s.serialize_seq(Some(scopes.len()))?;
        for st in scopes {
            if st.incarnation.len() != 16 {
                return Err(serde::ser::Error::custom(
                    "scope incarnation must be exactly 16 bytes",
                ));
            }
            seq.serialize_element(&(&st.repo, serde_bytes::Bytes::new(&st.incarnation)))?;
        }
        seq.end()
    }

    /// Outer array of entries; each entry is an exact 2-tuple
    /// (tuple deserialization routes through `deserialize_tuple(2)`,
    /// which rmp-serde enforces as exact length).
    pub(super) fn deserialize<'de, D: serde::Deserializer<'de>>(
        d: D,
    ) -> Result<Vec<ScopeTable>, D::Error> {
        struct ScopeSeqVisitor;

        impl<'de> serde::de::Visitor<'de> for ScopeSeqVisitor {
            type Value = Vec<ScopeTable>;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("an array of [repo: str, incarnation: bin16] scope entries")
            }

            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<Self::Value, A::Error> {
                let mut out = Vec::new();
                while let Some(entry) = seq.next_element::<(RepoName, Incarnation)>()? {
                    out.push(ScopeTable {
                        repo: entry.0 .0,
                        incarnation: entry.1 .0,
                    });
                }
                Ok(out)
            }
        }

        d.deserialize_seq(ScopeSeqVisitor)
    }

    /// Newtype around a repo name that accepts ONLY msgpack `str`
    /// (never UTF-8 `bin` via bytes/seq paths).
    struct RepoName(String);

    impl<'de> serde::Deserialize<'de> for RepoName {
        fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
            struct RepoNameVisitor;

            impl<'de> serde::de::Visitor<'de> for RepoNameVisitor {
                type Value = RepoName;

                fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                    f.write_str("a msgpack str repo name")
                }

                fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
                    Ok(RepoName(v.to_owned()))
                }

                fn visit_borrowed_str<E: serde::de::Error>(
                    self,
                    v: &'de str,
                ) -> Result<Self::Value, E> {
                    Ok(RepoName(v.to_owned()))
                }

                fn visit_string<E: serde::de::Error>(self, v: String) -> Result<Self::Value, E> {
                    Ok(RepoName(v))
                }
            }

            d.deserialize_any(RepoNameVisitor)
        }
    }

    /// Newtype around a 16-byte incarnation that accepts ONLY msgpack
    /// `bin` bytes of exactly that length.
    struct Incarnation(Vec<u8>);

    impl<'de> serde::Deserialize<'de> for Incarnation {
        fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
            struct IncVisitor;

            impl<'de> serde::de::Visitor<'de> for IncVisitor {
                type Value = Incarnation;

                fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                    f.write_str("a 16-byte msgpack bin incarnation")
                }

                fn visit_bytes<E: serde::de::Error>(self, v: &[u8]) -> Result<Self::Value, E> {
                    if v.len() != 16 {
                        return Err(E::invalid_length(v.len(), &"exactly 16 bytes"));
                    }
                    Ok(Incarnation(v.to_vec()))
                }

                fn visit_borrowed_bytes<E: serde::de::Error>(
                    self,
                    v: &'de [u8],
                ) -> Result<Self::Value, E> {
                    self.visit_bytes(v)
                }

                fn visit_byte_buf<E: serde::de::Error>(self, v: Vec<u8>) -> Result<Self::Value, E> {
                    self.visit_bytes(&v)
                }
            }

            // Pinned rmp-serde behavior: only `deserialize_any` sets
            // `allow_bytes = true`, routing msgpack BIN payloads to
            // `visit_bytes` (and STR to `visit_str`, which this visitor
            // deliberately does not implement). `deserialize_bytes` runs
            // with `allow_bytes = false` and CAN map BIN to `visit_seq`,
            // so it must not be used here.
            d.deserialize_any(IncVisitor)
        }
    }
}

/// Application-layer DB response.
///
/// WireCodec is implemented BY HAND below (not derived): the derived
/// numeric codec wraps struct-variant payloads in an extra one-entry map
/// (`{14: {…}}` around the fields), while FK1 §A.15 pins `Error` to the
/// flat external form `{14: <WireFault>}` (e.g. internal Fault code 10 =
/// `81 0e 81 00 0a`). Every non-`Error` arm below is byte-for-byte the
/// shape the derive generated.
///
/// `#[non_exhaustive]`: new reply operations are added over releases, so
/// downstream `match`es must carry a wildcard arm that refuses an unknown
/// reply (e.g. map it to a protocol error), never silently accept it.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum DbResponse {
    /// Reply to [`DbRequest::Ping`].
    Pong,
    /// Settlement through a position, not evidence an unknown write committed.
    VisibilityObserved {
        version: u64,
        visibility: VisibilityState,
    },
    /// Structured read-wait failure; no older snapshot was substituted.
    AsOfVisibilityTimeout {
        fault: Box<crate::wire::WireFault>,
        requested: u64,
        visible_through: u64,
        blocking_version: u64,
    },
    /// Successful batch execution.
    Batch {
        /// Full [`BatchResponse`] — no fields dropped.
        response: BatchResponse,
    },
    /// Successful [`DbRequest::CreateScramUser`].
    UserCreated {
        /// Echoed user name (post-normalisation).
        name: String,
        /// Stable 16-byte user_id assigned by the directory.
        user_id: Vec<u8>,
    },
    /// Successful [`DbRequest::SetSuperuser`] — the target's superuser flag
    /// is now `on`.
    SuperuserSet {
        /// Echoed target username.
        user: String,
        /// Echoed requested state (`true` = granted, `false` = revoked).
        on: bool,
    },
    /// Successful [`DbRequest::SetReplicator`] — the target's replicator
    /// flag is now `on`.
    ReplicatorSet {
        /// Echoed target username.
        user: String,
        /// Echoed requested state (`true` = granted, `false` = revoked).
        on: bool,
    },
    /// Successful [`crate::batch::BatchOp::ListActivity`] — one bounded page
    /// of the operator activity view (R4b step 1). Rows carry ids, actor,
    /// db, op-kind names, timing and state only; never credentials or
    /// literals (D3).
    ActivityPage {
        /// The rendered rows plus the opaque continuation token, if more
        /// remain.
        page: ActivityPage,
    },
    /// Successful [`crate::batch::BatchOp::ListShapeStats`] — one bounded page
    /// of per-shape execution statistics for one repository (R4b step 4).
    /// Carries canonical shape hashes and counters only; never literals,
    /// field names, table names or credentials.
    ShapeStatsPage {
        /// The deterministically ordered rows plus the `(other)` fold totals.
        page: ShapeStatsPage,
    },
    /// Successful [`crate::batch::BatchOp::ResetShapeStats`] — the repository's
    /// local shape registry (including the `(other)` fold row) is now empty
    /// (R4b step 4). Carries no rows and no counters; never literals, field
    /// names, table names or credentials.
    ShapeStatsReset,

    /// DB-layer failure (permission, planner, query, lock-timeout, …).
    /// Not a protocol error; the wire frame is a normal `ResponseEnvelope`.
    Error {
        /// Stable numeric fault code and optional scoped context.
        fault: Box<crate::wire::WireFault>,
    },

    // --- Phase B: interactive (multi-call) transactions ---
    /// Reply to [`DbRequest::TxBegin`] — the minted handle + the snapshot
    /// version the transaction reads at.
    #[non_exhaustive]
    TxOpened {
        /// Opaque handle for subsequent `TxExecute`/`TxCommit`/`TxRollback`.
        tx_handle: u64,
        /// MVCC version the transaction's snapshot reads at.
        snapshot_version: u64,
        /// Effective isolation (`"snapshot"` | `"serializable"`).
        isolation: String,
        /// Effective idle timeout in seconds; omitted by servers without timing metadata.
        idle_timeout_secs: Option<u64>,
        /// Effective absolute lifetime in seconds; omitted by servers without timing metadata.
        lifetime_secs: Option<u64>,
    },
    /// Reply to [`DbRequest::TxExecute`] — the same [`BatchResponse`] a non-tx
    /// `Execute` returns, except `BatchResponse.transaction` stays `None`
    /// (the tx is still open; there is no per-call commit outcome yet).
    TxBatch {
        /// Full [`BatchResponse`] for this call.
        response: BatchResponse,
    },
    /// Reply to [`DbRequest::TxCommit`] — the commit outcome, produced at
    /// COMMIT time rather than per batch.
    TxCommitted {
        /// Committed-or-aborted transaction info.
        transaction: TransactionInfo,
    },
    /// Reply to [`DbRequest::TxRollback`].
    TxRolledBack {
        /// The handle that was rolled back.
        tx_handle: u64,
    },
    /// Privileged replication reply (mirrors [`DbRequest::Repl`]). The
    /// nested [`ReplResponse`] carries `leader_epoch` on every variant for
    /// VR-style fencing (§5.2).
    Repl(ReplResponse),

    /// Reply to [`DbRequest::ChangePasswordChallenge`] — the server-issued
    /// challenge view (spec §12.5 `challenge_cp`).
    ChangePasswordChallenge {
        /// Fresh CSPRNG nonce issued by the server for this challenge.
        server_nonce_cp: Vec<u8>,
        /// User's current salt (echoed for client convenience).
        salt: Vec<u8>,
        /// User's current KDF memory cost (KB) — `proof_old` uses these.
        kdf_memory_kb: u32,
        /// User's current KDF time cost (passes).
        kdf_time: u32,
        /// User's current KDF parallelism.
        kdf_parallelism: u32,
        /// User's current Argon2 algorithm version byte.
        kdf_argon2_version: u8,
    },
    /// Successful reply to [`DbRequest::ChangePasswordVerify`]. No payload
    /// beyond ok — the client already knows its own new credentials.
    ChangePasswordOk,

    // --- FG-5a: server-side result cursors (wire protocol only — see
    // `docs/guide-docs/client-server-protocol-spec/CURSORS.md`) ---
    /// Reply to both [`DbRequest::CreateCursor`] (first page) and
    /// [`DbRequest::FetchNext`] (subsequent pages).
    CursorPage {
        /// The cursor this page belongs to (echoed on `CreateCursor`, the
        /// same id the caller supplied on `FetchNext`).
        cursor_id: CursorId,
        /// This page's records/stats — reuses the existing [`QueryResult`]
        /// shape, so a cursor page looks exactly like a regular read result.
        page: Box<QueryResult>,
        /// `true` if more pages remain (a further `FetchNext` will return
        /// at least one more record); `false` when this page was the last
        /// and the server has already released the cursor.
        has_more: bool,
    },
    /// Reply to [`DbRequest::CancelCursor`] — also the (idempotent) reply
    /// when the target cursor was already closed or never existed.
    CursorClosed {
        /// The cursor id that is now (or already was) closed.
        cursor_id: CursorId,
    },
    /// Reply to [`DbRequest::GetDdlOpStatus`].
    ///
    /// Returns the full operation status if found, `None` if the operation
    /// is unknown (GC'd, never existed, or a pre-RFC op that had no op_id).
    DdlOpStatus {
        /// The operation's full status, or `None` if unknown.
        status: Option<crate::read::DdlOpStatus>,
    },
    /// Reply to [`crate::batch::BatchOp::CancelRequest`].
    CancelOutcome {
        /// The cancellation attempt's result, not the target batch's reply.
        outcome: CancelOutcome,
    },
    /// Reply to [`DbRequest::Status`] — the operator state snapshot
    /// ([`OperatorStatus`]).
    Status {
        /// The observed server state.
        status: OperatorStatus,
    },
    /// Reply to [`DbRequest::GetRecord`] — the one record the exact
    /// key resolved to (the same shape a batch read returns). A
    /// missing record is a typed `DbResponse::Error` with code
    /// `not_found`, never an empty success.
    Record {
        /// The record at the requested key.
        record: QueryRecord,
    },
    /// Reply to [`DbRequest::ListAuthKeys`] — the administerable keys.
    AuthKeysListed {
        /// The authentication keys (public material only).
        keys: Vec<AuthKeyView>,
    },
    /// Reply to [`DbRequest::BeginAuthKeyEnrollment`] — the challenge.
    AuthKeyEnrollmentChallenge {
        /// Identifier of the pending enrollment challenge.
        challenge_id: String,
        /// 32 bytes covered by the enrollment transcript, never signed alone.
        nonce: Vec<u8>,
        /// When the challenge expires, ns since the Unix epoch.
        expires_at_ns: u64,
    },
    /// Reply to [`DbRequest::AddAuthKey`] — the enrolled key view.
    AuthKeyAdded {
        /// The newly enrolled key.
        key: AuthKeyView,
    },
    /// Reply to [`DbRequest::RevokeAuthKey`] — the revoked key id.
    AuthKeyRevoked {
        /// The revoked key identifier.
        kid: String,
    },
    /// Reply to [`DbRequest::Logout`] and [`DbRequest::KickSessions`].
    SessionsEnded(SessionsEnded),
    /// Reply to [`DbRequest::OpenRestSession`]. The handle works only on the
    /// REST listener and only for the current session generation.
    RestSessionOpened {
        /// REST session handle (32 bytes).
        handle: Vec<u8>,
        /// Session generation bound into every request proof.
        generation: u64,
        /// Generation nonce bound into every request proof (32 bytes).
        generation_nonce: Vec<u8>,
        /// SHA-256 of the DER certificate the REST listener serves.
        certificate_sha256: Vec<u8>,
        /// Absolute end of the session, ns since the Unix epoch.
        expires_at_ns: u64,
        /// Smallest query-language major the server supports. The server
        /// ALWAYS sends both members; `None` means the granting peer did
        /// not announce a range (the client refuses such a grant with
        /// the typed version error — the decode itself must not fail).
        /// Appended after `expires_at_ns` so the earlier member order
        /// stays stable.
        query_version_min: Option<u8>,
        /// Largest query-language major the server supports. The server
        /// ALWAYS sends both members; `None` means the granting peer did
        /// not announce a range (see `query_version_min`).
        query_version_max: Option<u8>,
    },
    /// Reply to [`DbRequest::IssueRestNonces`].
    RestNoncesIssued {
        /// The nonces, 32 bytes each, concatenated.
        nonces: Vec<u8>,
        /// Lifetime of each nonce in milliseconds.
        ttl_ms: u32,
    },
    /// Reply to [`crate::batch::BatchOp::ReadLog`].
    ReadLog(ReadLogReply),
    /// Reply to [`crate::batch::BatchOp::ReadAudit`]. It has no authentication
    /// codes of the audit chain.
    ReadAudit(ReadAuditReply),
    /// Reply to [`crate::batch::BatchOp::ServerMetrics`].
    ServerMetrics(ServerMetricsReply),
}

impl DbResponse {
    /// Build the successful reply to [`DbRequest::TxBegin`].
    pub fn tx_opened(
        tx_handle: u64,
        snapshot_version: u64,
        isolation: impl Into<String>,
        idle_timeout_secs: Option<u64>,
        lifetime_secs: Option<u64>,
    ) -> Self {
        Self::TxOpened {
            tx_handle,
            snapshot_version,
            isolation: isolation.into(),
            idle_timeout_secs,
            lifetime_secs,
        }
    }
}

/// How many sessions a logout or a kick ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionsEnded {
    /// Number of session families ended.
    pub count: u32,
}

// --- FW-3 (FK1 §A.15): hand-written WireCodec for `DbResponse`. ---
// Implementation lives in private path modules to keep this file
// under the 1000-line budget; paths resolve relative to
// `db_message.rs`.
#[path = "preflight/reply/db_response_codec.rs"]
mod db_response_codec;
#[path = "preflight/reply/db_response_payloads.rs"]
mod db_response_payloads;

/// Stable codes used by [`DbResponse::Error`].
pub mod error_code {
    /// The target batch stopped cooperatively after a cancellation request.
    pub const CANCELLED: &str = "cancelled";
}
