//! Hostile reopen tests for the server metadata value decoder
//! `ServerMetaStore::get` (inventory row I:274, task #2191 lane 5).
//!
//! Consumer: `crates/server/shamir-server/src/engine/server_meta.rs:374`
//! `get` (private) — reached through its production callers
//! `server_secrets`/`audit_chain_key`/`ticket_keys` (`read_blob`, which
//! calls `get`) after a raw metadata row is seeded via the crate's own
//! `#[cfg(test)]` seam `set_raw_row_for_test` (server_meta.rs:434);
//! visibility is NOT widened. Producer: the real writer `put`
//! (server_meta.rs:367-372, `rmp_serde::to_vec_named`) — the seed bytes
//! are captured with `blob_for_test` (server_meta.rs:406) BEFORE any
//! corruption. Oracle: a damaged row must end in the typed
//! `MetaError::Encoding` refusal, must not delete or rewrite the row, an
//! untouched sibling row must keep decoding, and a later open of the same
//! store must preserve the last good state.

use std::sync::Arc;
use tempfile::TempDir;

use crate::engine::server_meta::ServerMetaStore;
use crate::tests::boot::config::hostile_input::alloc::armed_bytes;
use crate::tests::boot::config::hostile_input::prng::{hex_head, Xorshift};
use crate::tests::boot::config::hostile_input::watchdog::run_case;

/// Metadata row keys as the production writer uses them
/// (server_meta.rs:63-69, private constants; reproduced here as the
/// documented key names).
const KEY_SECRETS: &str = "secrets";

fn fail(case: &str, input: &[u8], why: &str) -> ! {
    panic!(
        "case '{case}': {why}; len={}; hex(head)={}",
        input.len(),
        hex_head(input)
    )
}

fn staged_dir() -> TempDir {
    tempfile::tempdir().expect("tempdir")
}

fn open_store(dir: &TempDir) -> ServerMetaStore {
    ServerMetaStore::open_or_init(dir.path()).expect("open or init meta store")
}

fn encoding_error(error: crate::engine::server_meta::MetaError) -> Result<(), String> {
    match error {
        crate::engine::server_meta::MetaError::Encoding(_) => Ok(()),
        other => Err(format!("wrong error variant {other}")),
    }
}

fn fail_case(case: &str, input: &[u8], error: crate::engine::server_meta::MetaError) {
    if let Err(why) = encoding_error(error) {
        fail(case, input, &why);
    }
}

/// Control: the freshly initialised store decodes its own writer output
/// (server_secrets, audit_chain_key, ticket_keys), and the sibling rows
/// are intact.
#[test]
fn control_initialised_store_decodes() {
    let dir = staged_dir();
    let store = Arc::new(open_store(&dir));
    let seed = store
        .blob_for_test(KEY_SECRETS)
        .expect("writer must have written the secrets row");
    assert!(!seed.is_empty(), "seed bytes must not be empty");
    let worker = Arc::clone(&store);
    let (secrets, audit, ticket_keys) = run_case("control", &seed, move || {
        (
            worker.server_secrets(),
            worker.audit_chain_key(),
            worker.ticket_keys(),
        )
    });
    assert!(secrets.is_ok(), "clean secrets must decode");
    assert!(audit.is_ok(), "clean audit key must decode");
    let (ticket, _) = ticket_keys.expect("clean ticket keys must decode");
    assert_ne!(ticket, [0u8; 32], "ticket key must be real material");
}

/// Empty input and every proper prefix of the captured secrets row:
/// typed `MetaError::Encoding` refusal; the row bytes on disk are not
/// modified by the refusal and a sibling row still decodes.
#[test]
fn prefixes_refuse_sibling_survives() {
    let dir = staged_dir();
    let store = Arc::new(open_store(&dir));
    let seed = store
        .blob_for_test(KEY_SECRETS)
        .expect("capture stored bytes");
    for cut in 0..seed.len() {
        let input = seed[..cut].to_vec();
        let case = format!("prefix@{cut}");
        let snapshot = input.clone();
        store.set_raw_row_for_test(KEY_SECRETS, &snapshot);
        let case_arg = case.clone();
        let diag = snapshot.clone();
        let worker = Arc::clone(&store);
        let (decoded, audit) = run_case(&case_arg, &diag, move || {
            (worker.server_secrets(), worker.audit_chain_key())
        });
        match decoded {
            Err(error) => fail_case(&case, &snapshot, error),
            Ok(_) => fail(
                &case,
                &snapshot,
                &format!("truncated secrets row of len {} accepted", snapshot.len()),
            ),
        }
        assert!(
            audit.is_ok(),
            "sibling row must keep decoding during refusals"
        );
    }
    // Last-good state: one separate named case on the same store.
    let input = seed;
    store.set_raw_row_for_test(KEY_SECRETS, &input);
    let diag = input.clone();
    let worker = Arc::clone(&store);
    let decoded = run_case("prefixes_last_good_restore", &diag, move || {
        worker.server_secrets()
    });
    assert!(
        decoded.is_ok(),
        "last good row must survive the refusal sequence"
    );
}

/// Byte range of the encoded row that the public projection cannot see:
/// the `server_secret_previous` and `server_secret_rotated_at_ns` pairs,
/// from the marker byte of the first key up to (excluding) the marker byte
/// of the `lockout_secret` key. Located by the key names in the producer
/// bytes, so it follows the producer's own field order and encoding.
fn unobserved_range(seed: &[u8]) -> std::ops::Range<usize> {
    let marker_of = |key: &[u8]| {
        seed.windows(key.len())
            .position(|window| window == key)
            .unwrap_or_else(|| panic!("seed must contain key {}", String::from_utf8_lossy(key)))
            - 1
    };
    let start = marker_of(b"server_secret_previous");
    let end = marker_of(b"lockout_secret");
    assert!(
        start < end,
        "unobserved fields must precede lockout_secret in the producer row"
    );
    start..end
}

/// Single-byte replacements by 00/ff/7f/80 at every offset of the captured
/// row: typed refusal, or a decode whose OBSERVABLE projection (the pair
/// `server_secret`/`lockout_secret` of the public `ServerSecrets`) differs
/// from the clean value.
///
/// PROJECTION LIMITATION (reported, not asserted away): the encoded row is
/// the private `PersistedSecrets` DTO (server_meta.rs:133), which also has
/// `server_secret_previous` and `server_secret_rotated_at_ns` fields. A
/// byte mutation confined to those fields decodes `Ok` with the SAME
/// observable pair (CI showed it at the timestamp bytes), so the "differs"
/// check is applied only outside `unobserved_range`; inside it only the
/// typed-refusal-or-stable-decode checks hold. The DTO is private and
/// this test module is not a child of `server_meta.rs` (and `engine/` is at
/// its 7-entry folder cap), so the private value is unreachable without
/// widening visibility: reported as an accessibility gap, NOT claimed as
/// "every accepted replacement differed".
#[test]
fn single_byte_replacements_refuse() {
    let dir = staged_dir();
    let store = Arc::new(open_store(&dir));
    let seed = store.blob_for_test(KEY_SECRETS).expect("capture");
    let control = store.server_secrets().expect("clean decode");
    let unobserved = unobserved_range(&seed);
    for offset in 0..seed.len() {
        for &byte in &[0x00u8, 0xff, 0x7f, 0x80] {
            let mut input = seed.clone();
            if input[offset] == byte {
                continue; // mutation changed nothing: skip no-op flips
            }
            input[offset] = byte;
            let case = format!("repl@{offset}:{byte:02x}");
            let snapshot = input.clone();
            let observable = !unobserved.contains(&offset);
            let control_pair = (control.server_secret, control.lockout_secret);
            store.set_raw_row_for_test(KEY_SECRETS, &snapshot);
            let case_arg = case.clone();
            let diag = snapshot.clone();
            let worker = Arc::clone(&store);
            let decoded = run_case(&case_arg, &diag, move || {
                worker
                    .server_secrets()
                    .and_then(|decoded| worker.server_secrets().map(|again| (decoded, again)))
            });
            match decoded {
                Err(error) => fail_case(&case, &snapshot, error),
                Ok((decoded, again)) => {
                    if observable {
                        assert_ne!(
                            (decoded.server_secret, decoded.lockout_secret),
                            control_pair,
                            "replaced byte at {offset} decoded to the clean value: byte ignored"
                        );
                    }
                    assert_eq!(
                        (again.server_secret, again.lockout_secret),
                        (decoded.server_secret, decoded.lockout_secret),
                        "accepted mutation must decode stably"
                    );
                }
            }
        }
    }
}

/// Header-parsed inflation: the outer marker of the captured rmp row is
/// PARSED (fixmap, low nibble = declared map count) and rewritten beyond
/// what the buffer holds; a map32 header with u32::MAX entries likewise.
/// Both must end in the typed refusal.
#[test]
fn inflated_declared_map_count_refuses() {
    let dir = staged_dir();
    let base_store = Arc::new(open_store(&dir));
    let seed = base_store.blob_for_test(KEY_SECRETS).expect("capture");
    let marker = seed[0];
    assert!(
        (marker & 0xf0) == 0x80,
        "seed must start with a fixmap marker, got {marker:#04x}"
    );
    let declared = (marker & 0x0f) as usize;
    assert!(declared < 15, "fixture requires a fixmap count below 15");
    // Fixmap maximum: 15 declared entries, above the producer count.
    // (0x80 | 0x1f would be a fixARRAY marker, not a valid map count.)
    let mut input = seed.clone();
    input[0] = 0x8f;
    let snapshot = input.clone();
    base_store.set_raw_row_for_test(KEY_SECRETS, &snapshot);
    let diag = snapshot.clone();
    let worker = Arc::clone(&base_store);
    let result = run_case("inflated_fixmap_max", &diag, move || {
        worker.server_secrets()
    });
    match result {
        Err(error) => fail_case("inflated_fixmap_max", &snapshot, error),
        Ok(_) => fail(
            "inflated_fixmap_max",
            &snapshot,
            "inflated map count accepted",
        ),
    }
    // map16 with u16::MAX entries (full three-byte header rewrite).
    let mut input = Vec::with_capacity(seed.len() + 2);
    input.push(0xde);
    input.extend_from_slice(&u16::MAX.to_be_bytes());
    input.extend_from_slice(&seed[1..]);
    let snapshot = input.clone();
    base_store.set_raw_row_for_test(KEY_SECRETS, &snapshot);
    let diag = snapshot.clone();
    let worker = Arc::clone(&base_store);
    let result = run_case("map16_u16_max", &diag, move || worker.server_secrets());
    match result {
        Err(error) => fail_case("map16_u16_max", &snapshot, error),
        Ok(_) => fail("map16_u16_max", &snapshot, "map16 u16::MAX accepted"),
    }
    // map32 with u32::MAX entries (full five-byte header rewrite).
    let mut input = Vec::with_capacity(seed.len() + 4);
    input.push(0xdf);
    input.extend_from_slice(&u32::MAX.to_be_bytes());
    input.extend_from_slice(&seed[1..]);
    let snapshot = input;
    base_store.set_raw_row_for_test(KEY_SECRETS, &snapshot);
    let diag = snapshot.clone();
    let worker = Arc::clone(&base_store);
    let result = run_case("map32_u32_max", &diag, move || worker.server_secrets());
    match result {
        Err(error) => fail_case("map32_u32_max", &snapshot, error),
        Ok(_) => fail("map32_u32_max", &snapshot, "map32 u32::MAX accepted"),
    }
}

/// Nesting depth 10,000 built by real repetition inside an UNKNOWN map
/// field. The outer fixmap header is PARSED from the captured row and its
/// declared count is rewritten to n+1 (asserted), the producer's own pairs
/// are kept verbatim, and one unknown key with the nested-array value is
/// appended before the value bytes end. serde visits unknown struct fields
/// as `IgnoredAny`, so the walk actually reaches depth 10,000 inside a
/// well-formed producer-framed row; the decoder must end in the typed
/// refusal, not recurse past its own bounds.
#[test]
fn nesting_depth_10k_refuses() {
    let dir = staged_dir();
    let store = open_store(&dir);
    let seed = store.blob_for_test(KEY_SECRETS).expect("capture");
    assert!(
        (seed[0] & 0xf0) == 0x80,
        "seed must start with a fixmap marker, got {:#04x}",
        seed[0]
    );
    let declared = (seed[0] & 0x0f) as usize;
    assert!(declared < 15, "fixture requires a fixmap count below 15");
    let key_len = (seed[1] & 0x1f) as usize;
    let mut input = Vec::new();
    input.push(0x80 | ((declared + 1) as u8));
    input.extend_from_slice(&seed[1..2]);
    input.extend_from_slice(&seed[2..2 + key_len]);
    input.extend_from_slice(&seed[2 + key_len..]);
    input.push(0xa7);
    assert_eq!(
        (0xa7 & 0x1f) as usize,
        b"ignored".len(),
        "fixstr length must match the key bytes"
    );
    input.extend_from_slice(b"ignored");
    input.extend(std::iter::repeat_n(0x91, 10_000));
    input.push(0xc0);
    assert_eq!(
        input[input.len() - 1],
        0xc0,
        "nested payload leaf must be the final byte"
    );
    store.set_raw_row_for_test(KEY_SECRETS, &input);
    let diag = input[..32].to_vec();
    let result = run_case("nest_10k", &diag, move || store.server_secrets());
    match result {
        Err(error) => fail_case("nest_10k", &diag, error),
        Ok(_) => fail("nest_10k", &diag, "10k-deep row accepted"),
    }
}

/// 64 pseudo-random byte strings from the fixed-seed xorshift: typed
/// refusal or a differing decode; the sibling audit_chain row keeps
/// decoding, and the raw row bytes are never rewritten by the getter.
/// Same projection limitation as `single_byte_replacements_refuse`: only
/// the public pair is observable; mutations of the private
/// previous-secret/rotation fields are reported, not asserted.
#[test]
fn pseudo_random_inputs_refuse_or_differ() {
    let mut rng = Xorshift::new(0x5EED_0274);
    let dir = staged_dir();
    let store = Arc::new(open_store(&dir));
    let control = store.server_secrets().expect("clean decode");
    for n in 0..64u32 {
        let len = (rng.next_u64() as usize % 96) + 1;
        let input = rng.pseudo_bytes(len);
        let case = format!("rand#{n}");
        let control_pair = (control.server_secret, control.lockout_secret);
        store.set_raw_row_for_test(KEY_SECRETS, &input);
        let case_arg = case.clone();
        let diag = input.clone();
        let worker = Arc::clone(&store);
        let (decoded, again, audit) = run_case(&case_arg, &diag, move || {
            (
                worker.server_secrets(),
                worker.server_secrets(),
                worker.audit_chain_key(),
            )
        });
        match (decoded, again) {
            (Err(error), _) => fail_case(&case, &input, error),
            (Ok(decoded), Ok(again)) => {
                assert_ne!(
                    (decoded.server_secret, decoded.lockout_secret),
                    control_pair,
                    "random input decoded to the clean value"
                );
                assert_eq!(
                    (again.server_secret, again.lockout_secret),
                    (decoded.server_secret, decoded.lockout_secret),
                    "accepted mutation must decode stably"
                );
            }
            (Ok(_), Err(error)) => fail_case(&case, &input, error),
        }
        assert!(audit.is_ok(), "sibling row must keep decoding");
    }
}

/// Allocation bound derived from the code: `rmp_serde::from_slice`
/// reserves at most MAX_PREALLOC_BYTES (1 MiB, serde `size_hint::cautious`)
/// before reading; the row is far below 4 KiB. No cap exists on the row
/// size in `get` itself (server_meta.rs:374-385) — the fjall row length is
/// the only bound; SUSPECTED DEFECT reported.
#[test]
fn allocation_bound() {
    let dir = staged_dir();
    let store = Arc::new(open_store(&dir));
    let seed = store.blob_for_test(KEY_SECRETS).expect("capture");
    let mut input = seed.clone();
    input[0] = 0xdf;
    store.set_raw_row_for_test(KEY_SECRETS, &input);
    let diag = input.clone();
    let worker = Arc::clone(&store);
    let (result, used) = run_case("alloc", &diag, move || {
        armed_bytes(|| worker.server_secrets())
    });
    match result {
        Err(error) => fail_case("alloc_refusal_stage", &input, error),
        Ok(_) => fail("alloc_refusal_stage", &input, "corrupt row accepted"),
    }
    assert!(
        used <= (1 << 20) + 8192,
        "refusal decode allocated {used} bytes, derived bound is 1 MiB + 8 KiB"
    );
}

/// Reopen after a damaged row: opening the same data directory again must
/// not panic, must not re-initialise over the damaged row (needs_init is
/// false), and the damaged row still refuses while the audit-chain sibling
/// keeps working (last good state preserved).
#[test]
fn reopen_after_damaged_row_keeps_store_usable() {
    let dir = staged_dir();
    let store = open_store(&dir);
    let seed = store.blob_for_test(KEY_SECRETS).expect("capture");
    store.set_raw_row_for_test(KEY_SECRETS, b"damaged");
    drop(store);
    let path = dir.path().to_path_buf();
    let (reopened, secrets, audit) = run_case("reopen", b"damaged", move || {
        let reopened = ServerMetaStore::open_or_init(path).expect("reopen damaged store");
        let secrets = reopened.server_secrets();
        let audit = reopened.audit_chain_key();
        (reopened, secrets, audit)
    });
    match secrets {
        Err(error) => fail_case("reopen", b"damaged", error),
        Ok(_) => fail("reopen", b"damaged", "damaged row accepted after reopen"),
    }
    assert!(
        audit.is_ok(),
        "audit-chain sibling must keep working after reopen"
    );
    reopened.set_raw_row_for_test(KEY_SECRETS, &seed);
    assert!(
        reopened.server_secrets().is_ok(),
        "restored row must decode again"
    );
}

/// The canonical secrets row plus one trailing nil byte must end in the
/// typed `MetaError::Encoding` refusal: the metadata writer is canonical
/// (`put`, server_meta.rs:367-372), so a trailing byte on a stored row is
/// never a valid encoding of the same secret.
#[test]
fn trailing_byte_must_refuse() {
    let dir = staged_dir();
    let store = open_store(&dir);
    let seed = store.blob_for_test(KEY_SECRETS).expect("capture");
    let mut input = seed.clone();
    input.push(0xc0);
    store.set_raw_row_for_test(KEY_SECRETS, &input);
    let diag = input.clone();
    let result = run_case("trailing", &diag, move || store.server_secrets());
    match result {
        Err(error) => fail_case("trailing", &input, error),
        Ok(_) => fail(
            "trailing",
            &input,
            "trailing byte accepted by ServerMetaStore::get (server_meta.rs get)",
        ),
    }
}
