//! Domain separation tags (spec §17).
//!
//! All ASCII byte strings used as fixed prefixes in HMAC / HKDF / sign inputs.
//! Bumping protocol version requires renaming each tag (`-v2` etc) so that
//! cross-version cryptographic confusion is structurally impossible.

/// SCRAM client key derivation label (RFC 5802).
pub const CLIENT_KEY: &[u8] = b"Client Key";

/// SCRAM server key derivation label (RFC 5802).
pub const SERVER_KEY: &[u8] = b"Server Key";

/// HKDF salt for anti-enumeration `fake_blob` (spec §5.2.1).
pub const FAKE_SALT_V1: &[u8] = b"SHAMIR-FAKE-SALT-v1";

/// `auth_message` header (spec §4.1) — 14 bytes.
pub const AUTH_V1: &[u8] = b"SHAMIR-AUTH-v1";

/// `auth_message_cp` header for `changePassword` (spec §12.5).
pub const CHGPW_V1: &[u8] = b"SHAMIR-CHGPW-v1";

/// `identity_input` prefix (spec §5.2.4).
pub const IDENTITY_V1: &[u8] = b"SHAMIR-IDENTITY-v1";

/// Challenge identity signature prefix (SCRAM-PIN-ORDER §3.1).
pub const CHALLENGE_ID_V1: &[u8] = b"SHAMIR-CHALLENGE-ID-v1";

/// Bootstrap challenge signature prefix (spec §11.3.3).
pub const BOOTSTRAP_V1: &[u8] = b"SHAMIR-BOOTSTRAP-v1";

/// Identity rotation broadcast event prefix (spec §12.2).
pub const ROTATE_V1: &[u8] = b"SHAMIR-ROTATE-v1";

/// Identity rotation orphan-recovery proof prefix (spec §6.5).
pub const ROTATE_PROOF_V1: &[u8] = b"SHAMIR-ROTATE-PROOF-v1";

/// TLS exporter label per RFC 9266 (spec §4.2).
pub const TLS_EXPORTER_LABEL: &[u8] = b"EXPORTER-ShamirDB-AUTH-v1";

/// Resumption ticket AAD prefix (SESSION_RESUMPTION §2.2).
pub const TICKET_V1: &[u8] = b"SHAMIR-TICKET-v1";

/// Resume identity-proof prefix (RV-CLIENT-DE75ADDD): the server signs
/// `RESUME_PROOF_V1 || client_nonce || tls_exporter` with its CURRENT
/// Ed25519 identity key so a resuming client can authenticate the peer
/// BEFORE disclosing the bearer ticket.
pub const RESUME_PROOF_V1: &[u8] = b"SHAMIR-RESUME-PROOF-v1";

/// User public-key fingerprint prefix (`SHA256(tag || public_key)`).
pub const AUTH_KEY_FINGERPRINT_V1: &[u8] = b"SHAMIR-AUTH-KEY-FINGERPRINT-v1";

/// Key-based login hello transcript tag.
pub const KEY_LOGIN_HELLO_V1: &[u8] = b"SHAMIR-KEY-LOGIN-HELLO-v1";

/// Key-based login challenge transcript tag.
pub const KEY_LOGIN_CHALLENGE_V1: &[u8] = b"SHAMIR-KEY-LOGIN-CHALLENGE-v1";

/// Key-based login credential-proof transcript tag.
pub const KEY_LOGIN_CREDENTIAL_PROOF_V1: &[u8] = b"SHAMIR-KEY-LOGIN-CREDENTIAL-PROOF-v1";

/// Key-based login session-key proof transcript tag.
pub const KEY_LOGIN_SESSION_KEY_V1: &[u8] = b"SHAMIR-KEY-LOGIN-SESSION-KEY-v1";

/// Key-based login receipt transcript tag.
pub const KEY_LOGIN_RECEIPT_V1: &[u8] = b"SHAMIR-KEY-LOGIN-RECEIPT-v1";

/// Session activation transcript tag.
pub const SESSION_ACTIVATION_V1: &[u8] = b"SHAMIR-SESSION-ACTIVATION-v1";

/// HKDF info for the session activation holder key.
pub const SESSION_ACTIVATION_HOLDER_V1: &[u8] = b"SHAMIR-SESSION-ACTIVATION-HOLDER-v1";

/// Session handle digest prefix.
pub const SESSION_HANDLE_DIGEST_V1: &[u8] = b"SHAMIR-SESSION-HANDLE-DIGEST-v1";

/// Session request transcript tag.
pub const SESSION_REQUEST_V1: &[u8] = b"SHAMIR-SESSION-REQUEST-v1";

/// Session reconnect challenge transcript tag.
pub const SESSION_RECONNECT_CHALLENGE_V1: &[u8] = b"SHAMIR-SESSION-RECONNECT-CHALLENGE-v1";

/// Session reconnect proof transcript tag.
pub const SESSION_RECONNECT_PROOF_V1: &[u8] = b"SHAMIR-SESSION-RECONNECT-PROOF-v1";

/// Session REST request proof transcript tag.
pub const SESSION_REST_REQUEST_V1: &[u8] = b"SHAMIR-SESSION-REST-REQUEST-v1";

/// Auth-key enrollment transcript tag (signed by the key being enrolled).
pub const AUTH_KEY_ENROLL_V1: &[u8] = b"SHAMIR-AUTH-KEY-ENROLL-v1";
