בְּשֵׁם יהוה הָרַחֲמָן וְהַחַנּוּן

# Backup Encryption: Automatic Encryption of Backup Copies

- Status: design (release-1 direction R2c)
- Brief: `docs/dev-artifacts/prompts/release/18-r2c-backup-encryption-design.md`
- Plan: `docs/dev-artifacts/release-1/README.md` (R2c — release blocker, wave 3), `docs/dev-artifacts/release-1/02-online-backup-and-encryption.md` §3 (threat model, scheme, operator key, "automatic", rotation/hygiene) and §6 (acceptance)
- Related: `docs/dev-artifacts/design/online-backup.md` (accepted 2026-11-16; its 4.6 leaves the layout extension point this document fills), `docs/dev-artifacts/design/format-stamp.md` (stamp observation in backups, 3.5), `docs/dev-artifacts/design/engine-metrics.md` (metric-name conventions), `docs/guide-docs/security/data-protection.md` (delegated at-rest model, 1.1-1.5)
- This document changes no code, test, CI or other document. OBSERVED = a fact in the current code, cited with `path:line`. PROPOSED = a decision of this document. Paths without a `docs/` prefix are relative to `crates/`.
- Boundaries: the online backup protocol itself is R2a (accepted design, not redesigned here); point-in-time restore is R2b; scheduling/retention is R2d — boundary notes only. No new cryptographic primitive is designed or implemented; every primitive below comes from the existing dependency graph.

## 0. Summary and decisions

Today a backup copy is a plaintext recursive copy of `data_dir` with a plaintext
`manifest.json` (`server/shamir-sync/src/sync/durability/backup.rs:218`,
manifest writer `backup.rs:330`); anyone who obtains the destination directory
(object store, removable media, a storage administrator) reads the whole
database. The owner has decided that the database does not encrypt data at rest
but MUST encrypt what leaves the machine — backups — automatically
(`docs/dev-artifacts/release-1/README.md` principle 3, lines 43-48; owner
decision 2026-11-11 recorded at
`docs/dev-artifacts/release-1/02-online-backup-and-encryption.md:81-84`).

This design specifies envelope encryption of backup copies: a fresh random
32-byte data key (DEK) per backup, wrapped with an operator key (KEK); the copy
payload becomes one opaque encrypted container file; file names, the file list
and all hashes live INSIDE the ciphertext; the public header exposes only the
scheme id, format version, KDF parameters, key id and the wrapped DEK — an
attacker with the backup files learns nothing beyond file sizes, chunk sizes and
those public header fields. All primitives (AES-256-GCM, HKDF-SHA256, SHA-256,
Argon2id, OsRng, zeroize) are already in the dependency graph and most are
already wrapped by the public API of `shamir-connect`
(`net/shamir-connect/src/common/primitives/crypto.rs:352,375,401,202`), which
`shamir-sync` already depends on (`server/shamir-sync/Cargo.toml:15`). No new
crates.io package and no new external dependency is introduced.

Decisions (owner-level ones are repeated in section 9 with defaults):

| # | Decision | Where |
|---|---|---|
| E1 | AEAD = AES-256-GCM through the existing `shamir-connect` public wrappers; streaming chunk construction defined here (no new package, no new direct edge) | 3.2 |
| E2 | Encrypted copy = one opaque container `payload/payload.bin` + public header `backup.meta.json`; NO plaintext `manifest.json` on encrypted copies — the v2-shaped manifest moves inside the ciphertext (stated deviation from the loose reading of `online-backup.md` 4.6; required by the release plan "names and hashes inside the encrypted part") | 3.4 |
| E3 | Per-file random 16-byte salt, per-file subkey = HKDF-SHA256(DEK, salt); every (re)write of a payload file uses a fresh salt — nonce reuse across R2a's re-copy/retry passes is structurally impossible | 3.3 |
| E4 | Chunks of 1 MiB plaintext; 96-bit nonce = 8-byte chunk counter ‖ 4-byte flags (final-flag byte); AAD binds frame header + chunk index + final flag — truncation, reordering and substitution are detected per chunk | 3.3 |
| E5 | Inner manifest (names, order, sizes, plaintext SHA-256, consistency point) authenticated as the container's final record; its AAD binds the public header (scheme, KDF params, key id, container length, created-at, format epoch) | 3.5 |
| E6 | Operator key sources: key file (default), environment variable (opt-in, documented hazard), external key-provider hook (typed trait, no shell) | 4.1 |
| E7 | Modes `off` / `auto` / `required` in a new optional `[backup]` config block; when a key is configured, encryption is the default and a plaintext copy needs an explicit `--plaintext` override (only in `auto`); `required` refuses plaintext and refuses to run without a key | 5.1 |
| E8 | Rotation = re-wrap only: `backup-key rewrap` unwraps a copy's DEK with the old key and re-wraps with the new; the container is never rewritten | 4.4 |
| E9 | Key hygiene: zeroizing key types, redacted Debug, key id (not key material) in logs/metrics/audit; key files created and verified through a PROPOSED file-secrecy extension of `shamir-private-dir` | 4.3, 4.5 |
| E10 | `restore`/`verify` detect encryption from the header; wrong key refuses BEFORE the first staged byte is written; a legacy copy (plaintext manifest) restores as today; an encrypted copy on an OLD binary fails closed at `verify_manifest` | 5.2, 5.3 |
| E11 | `verify` without a key performs structural checks only; tamper detection REQUIRES the key (authenticated verify) — stated honestly against the release-plan acceptance | 5.3 |
| E12 | Bounded memory: one 1 MiB chunk buffer (the `hash_file_streaming` precedent) plus a 16 MiB cap on the inner manifest body | 3.6 |
| E13 | Dependency-graph changes: none external; one new direct workspace edge `shamir-sync → shamir-private-dir` (owner decision, 9/Q1) | 4.5, 9 |

What R2c does versus defers: the container format, header/manifest codecs, key
providers, modes, restore/verify dispatch, rotation tool, tests, guide section.
Defers: recipient public-key mode (new dependency — owner decision, 9/Q2),
compression before encryption (new dependency, 9/Q3), scheduled key rotation
(R2d), secret-inclusion policy (R2a copy-scope decision, boundary note 8.3).

## 1. Observed facts

Everything in this section is OBSERVED.

### 1.1 The current offline backup

* Entry: `backup(from, to)` (`server/shamir-sync/src/sync/durability/backup.rs:218`). It validates source existence/kind (`backup.rs:219-224`), refuses a destination inside the source (`backup.rs:225`, helper `:272-289`), observes the format stamp read-only (`backup.rs:229`), creates `<to>/<YYYYMMDD_HHMMSS>/` with `create_dir_all` and refuses an existing destination dir (`backup.rs:231-239`), copies recursively (`backup.rs:243`), writes the manifest (`backup.rs:245`), fsyncs the destination directory once (`backup.rs:250`) and returns `BackupReport` (`backup.rs:252-258`).
* Copy: `copy_dir_recursive` (`backup.rs:591`) skips only the top-level `cache/` subtree (`backup.rs:603-604`), skips symlinks/sockets/fifos with a warning (`backup.rs:632-634`), re-opens and `sync_all`s every copied file (`backup.rs:625-628`) and fsyncs every written directory (`backup.rs:652`).
* Streaming hash: `hash_file_streaming` (`backup.rs:58`) reads through a fixed 1 MiB buffer (`HASH_STREAM_BUFFER_SIZE`, `backup.rs:51`) — the bounded-memory precedent this design reuses for chunked encryption.
* Manifest v1: `Manifest { format_version: u32, created_at_unix_ns, files }` (`backup.rs:168-173`), const `MANIFEST_FORMAT_VERSION = 1` (`backup.rs:176`); entries `ManifestFileEntry { path, sha256, size_bytes }` with forward-slash normalization (`backup.rs:155-165`, `:398`). Written pretty-printed JSON, file synced (`backup.rs:343-345` per the F-19 doc `:201-217`).
* Verify (library only — there is NO offline `verify` CLI subcommand today; the dispatch at `server/shamir-server/src/main.rs:329-420` has `Backup`/`Restore` but no verify): `verify_manifest` (`backup.rs:411`) reads the whole manifest (`backup.rs:416`), refuses a wrong `format_version` (`:421-426`), cache paths (`:430-436`, helper `:490-496`), unsafe paths (`:442`, helper `:504-513`), duplicates (`:443-445`), checksum/size mismatch (`:448-464`), and files on disk not listed in the manifest (`:471-480`). Two properties matter for this design: (a) the manifest itself is NOT authenticated — anyone who can modify the copy can rewrite the manifest to match tampered files, so today's verification detects corruption, not tampering; (b) `Manifest` has no unknown-key preservation, so any additive v2 field changes the parse surface (the R2a design addresses this with preserved-unknown decoding, `online-backup.md` 4.5).
* CLI: `Subcmd::Backup { to }` / `Subcmd::Restore { from, force }` (`server/shamir-server/src/main.rs:137-167`), dispatched without booting the server (`main.rs:327-328`, calls `:372` and `:383`); config is loaded for every subcommand (`main.rs:303-304`), so an offline backup already reads the server config file.

### 1.2 The current restore

* Entry: `restore_with_probe(from, data_dir, force, probe)` (`server/shamir-sync/src/sync/durability/restore.rs:158`). Liveness probe unless `--force` (`restore.rs:167-170`); `verify_manifest(from)` BEFORE touching `data_dir` (`restore.rs:174`); the stamp gate `restore_snapshot_gate` (`restore.rs:180`); staging into an atomically-created sibling `<data_dir>.restore_tmp_<stamp>` (`restore.rs:183-214`, atomic `fs::create_dir` at `:203`); a copy failure cleans the stage dir (`restore.rs:217-224`); session-ticket invalidation inside the staged copy (`restore.rs:234`); the restore marker (`restore.rs:248`, consts `:331-332`); the atomic swap with the preserved `.pre_restore_backup_<ts>` sibling (`restore.rs:251-321`).
* Load-bearing order for this design: verification and key handling must complete before step 3 (the first staged write). A wrong-key refusal therefore has a natural checkpoint at the top of the function, before `restore.rs:183`.
* Restore never opens the engine; the copy is trusted after manifest/stamp checks; WAL recovery happens at next boot (`online-backup.md` §1.2 last bullet; R2a adds replay for `kind = "online"` — boundary, not redesigned here).

### 1.3 The manifest v2 of the accepted online-backup design

`docs/dev-artifacts/design/online-backup.md` 4.5 (lines 204-224) PROPOSES manifest v2: `format_version: 2`, `kind: "online"|"offline"`, `format_epoch`, `binary_version`, per-repo `consistency` positions, a `wal` listing, and preserved unknown keys; 4.6 (lines 226-236) PROPOSES the snapshot layout with `backup.meta.json` (`encryption: "none"`) and the R2c extension point: "when encryption lands, the payload moves under `payload/` with `backup.meta.json` describing it — a reader rule, not a format change". That whole document is DESIGN ONLY — none of it is code today (no `payload/`, no `backup.meta.json`, no v2 struct exist in `backup.rs`; the on-disk truth is still v1, §1.1). This design consumes the 4.6 extension point and does not redesign R2a.

### 1.4 Cryptographic primitives already in the dependency graph

All versions OBSERVED in `Cargo.lock`:

| Primitive | Crate@version | Lock lines | Already a DIRECT dep of |
|---|---|---|---|
| AEAD (AES-256-GCM) | `aes-gcm 0.11.1` | `Cargo.lock:51-62` | `shamir-connect` (`net/shamir-connect/Cargo.toml:29`) |
| KDF (extract/expand) | `hkdf 0.13.0` | `Cargo.lock:1666-1672` | `shamir-connect` (`Cargo.toml:26`) |
| Password KDF | `argon2 0.5.3` | `Cargo.lock:207-216` | `shamir-connect` (`Cargo.toml:24`) |
| MAC | `hmac 0.13.0` | `Cargo.lock:1675-1681` | `shamir-connect` (`Cargo.toml:25`) |
| Hash | `sha2 0.10.9` / `0.11.1` | `Cargo.lock:3388-3396, 3399-3407` | `shamir-sync` directly (`Cargo.toml:41`); used by `hash_file_streaming` (`backup.rs:21,61`) |
| CSPRNG | `getrandom 0.2.17/0.3.4/0.4.3`, `rand 0.8.6/0.9.4/0.10.3` | `Cargo.lock:1535-1569, 2784-2813` | `shamir-connect` (`Cargo.toml:32`) |
| Memory hygiene | `zeroize 1.8.2` | `Cargo.lock:5823-5829` | `shamir-sync` directly (`Cargo.toml:43`); `shamir-connect` (`Cargo.toml:31`) |
| TLS stack | `ring 0.17.14` (via rustls) | `Cargo.lock:2997-3008` | transitive |
| Fast hash (non-crypto) | `blake3 1.8.5` | `Cargo.lock:459-470` | transitive (fjall) — NOT used for anything below |

`chacha20poly1305` is NOT in `Cargo.lock` (verified by lockfile grep) — an XChaCha-based container would be a NEW package and is only noted as the owner-decision alternative (9/Q4). `shamir-sync` does NOT directly depend on `aes-gcm`/`hkdf`/`rand` today (`server/shamir-sync/Cargo.toml:13-52`) — but it does not need to: the wrappers it needs are already public in `shamir-connect`:

* `shamir_connect::common::crypto` is public: `pub mod common` (`net/shamir-connect/src/lib.rs:23`) → `pub use primitives::{crypto, ...}` (`net/shamir-connect/src/common/mod.rs:17`) → `pub mod crypto` (`net/shamir-connect/src/common/primitives/mod.rs:3`).
* `aes256gcm_encrypt` / `aes256gcm_decrypt` (`crypto.rs:352-392`, nonce+AAD API, tag appended), `aes256gcm_cipher` + `_with_cipher` pre-scheduled variants (`crypto.rs:401-441`), in-place detached-tag decrypt (`crypto.rs:456-468`), `pub use aes_gcm::Aes256Gcm as Aes256GcmCipher` (`crypto.rs:470-471`).
* `hkdf_sha256(ikm, salt, info, out)` (`crypto.rs:202-207`).
* `try_random_bytes` (OsRng, propagates entropy failure; `crypto.rs:62-80` area — legacy panicking wrapper at `:71-73`).
* `argon2id(password, salt, &KdfParams)` returning `Zeroizing<[u8;32]>` (`crypto.rs:227-242`) — the passphrase-mode KDF, same parameter type the server already uses for SCRAM (`KdfParams`, `crypto.rs:13`).
* `constant_time_eq` (`crypto.rs:193-195`) for any key-id comparison.

### 1.5 Existing key and secret handling

* Server secrets live in the `server_meta` fjall store: `ServerMetaStore` (`server/shamir-server/src/engine/server_meta.rs:200-245`) generates fresh random material at first open (`write_initial_state`, `:248-263`: `server_secret`, `lockout_secret`, `audit_chain_key`, `ticket_key`, `ed25519_seed`, `token_key` — all `try_random_bytes`), persists with `SyncAll` (`:197-199`), and returns the token MAC key zeroized and length-checked (`token_key()`, `:440-453`, `TokenKey` newtype `:176-184`). ALL key material is redacted from Debug (`:207-221`).
* `shamir-connect`'s in-memory `ServerSecrets` is `#[derive(Zeroize, ZeroizeOnDrop)]` with a redacted Debug (`net/shamir-connect/src/server/infra/config.rs:29-44`); the doc comment honestly notes that copies held by callers and expanded cipher schedules are NOT wiped (`:26-28`).
* These server secrets are exactly what a backup copy CONTAINS today (`server_meta/` is copied like any other file, §1.1). Consequence: the backup encryption key must NOT be derived from or stored in `server_meta` — a copy would then carry the key that decrypts it. The operator key is configured OUTSIDE the data directory (PROPOSED, §4).
* The TLS key pair is an operator-configured plaintext file pair on disk (`config.tls`, `boot/config.rs:129`; documented posture `docs/guide-docs/security/data-protection.md:89-103` — owner-only file permissions, `0600`, gitignored). The backup operator key file follows the same operator-secret pattern (PROPOSED, 4.5).
* Config schema: `Config` is `#[serde(deny_unknown_fields)]` (`server/shamir-server/src/boot/config.rs:103-104`) — any new `[backup]` block is a schema addition; a config file containing it fails to parse on binaries older than the feature (stated, not hidden; 9/Q6).

### 1.6 The private-directory crate

`shamir-private-dir` (`foundation/shamir-private-dir/src/lib.rs:1-32`) exposes exactly two operations on DIRECTORIES: `create_private_dir` / `verify_private_dir` (`lib.rs:27-30`). Unix: mode-`0700`, euid-owned, no symlink at the final component (`unix.rs:12-24` create, `:30-46` verify — final component only). Windows: atomically created directory with a protected one-ACE DACL `D:P(A;OICI;FA;;;<sid>)` (`windows.rs:46-48,61-77`) and a full descriptor walk on verify — reparse-bit, owner `EqualSid`, `SE_DACL_PROTECTED`, exactly one allow ACE with `FILE_ALL_ACCESS` and inheritance flags (`windows.rs:104-255`). There is NO file-level secrecy helper today; §4.5 PROPOSES one, extending this crate rather than duplicating its logic.

### 1.7 Guide and plan cross-references

* The operations guide documents stop-and-copy backup under `## 8. Backup` (`docs/guide-docs/guide/07-operations.md:856-937`) and explicitly says the offline copy contains "TLS PEM" (`:869-870`) — i.e. secret-bearing files already land in today's plaintext copies; R2c changes their confidentiality the moment a key is configured.
* Release-plan acceptance for R2c (`docs/dev-artifacts/release-1/README.md:102-103`): "при заданном ключе каждая копия зашифрована, восстановление с неверным ключом отклоняется до записи первого файла"; section 6 of `02-online-backup-and-encryption.md:154-165` adds tamper-refusal, re-wrap without re-encryption, and guide coverage.

## 2. Threat model and requirements as testable properties

### 2.1 Threat model (release-plan §3, restated)

Protected: confidentiality and integrity of a backup copy once it leaves the
server machine — object storage, removable media, a storage-side administrator,
anyone who later obtains the destination directory. NOT protected: an attacker
who holds BOTH the operator key AND the running server (they can already read
the live database and make their own copies); a host-level attacker with
`data_dir` read access before the copy happens (the delegated at-rest model,
`data-protection.md` 1.1-1.3, unchanged); denial of service (an attacker who
destroys the copy destroys the backup regardless of encryption); replay of an
OLD-but-valid copy onto a restored server — authentication proves WHO made the
copy (key holder), not WHEN the operator should want it; that stays an
operator-procedure concern, stated as a residual (2.3, P8).

### 2.2 What the attacker learns from an encrypted copy (P1)

Public bytes of an encrypted snapshot: `backup.meta.json` (scheme id, format
version, created-at timestamp, KDF parameters, key id, wrapped DEK, container
byte length, chunk size) and the container's total size. Everything else — file
names, count, tree shape, directory structure, plaintext hashes, the R2a
consistency point, the stamp epoch — is inside the ciphertext (E2, E5; release
plan `02-online-backup-and-encryption.md:98-102`). Leaked aggregate = total
plaintext size modulo per-chunk padding to the 16-byte GCM block and per-file
16-byte tags; chunk size is public so per-file sizes are recoverable as
`frames[i].plaintext_len` only AFTER decryption, never from public bytes.

### 2.3 Requirements (each testable; test mapping in §6)

* **P1 Confidentiality.** For an attacker holding only the backup files: every plaintext byte of every database file, all file names, file count and the plaintext hashes are computationally indistinguishable from random beyond the public header of 2.2. Testable: structure test asserting the public directory contains exactly `backup.meta.json` + `payload/payload.bin` and nothing else; no other file ever created under the destination during backup (filesystem snapshot before/after).
* **P2 Tamper detection of every byte.** Any modification — a flipped bit in any chunk, a deleted/truncated/reordered/replicated chunk, a modified frame header, a modified wrapped DEK, a modified public-header field, a modified inner manifest, an added or removed payload file, trailing junk after the last chunk — is detected before any plaintext is written to the restore stage. Testable: the §6 tamper matrix, each case asserting refusal and an untouched `data_dir`.
* **P3 Wrong key refused before first output.** With a wrong (but well-formed) key, restore unwraps the DEK (AEAD tag check, `crypto.rs:375-392` semantics), fails, and returns BEFORE the staging directory is created (before the `restore.rs:183` analogue). Testable: run restore with a wrong key against a live-sized fixture; assert the sibling stage dir does not exist afterwards.
* **P4 No plaintext at the backup destination.** During an encrypted backup, no intermediate plaintext of any database file is ever written under the destination root — encryption is inline in the copy stream (read source chunk → encrypt → write ciphertext chunk), never copy-then-encrypt-in-place. Testable: destination tree contains only the two public artefacts at every checkpoint (P1's snapshot test repeated mid-copy for the offline path; R2a integration inherits it via the copy engine once online lands).
* **P5 Bounded memory.** Peak heap for payload encryption/decryption is O(chunk_size + manifest_cap) = 1 MiB + 16 MiB, independent of file and database size (E12). Testable: stream a 256 MiB synthetic file; assert completion with the fixed buffer (allocation-counting hook in a unit test, same spirit as `hash_file_streaming`'s doc `backup.rs:48-57`).
* **P6 Key-loss behaviour (honest failure).** A lost operator key makes every copy wrapped under it unrecoverable — permanently, by design. No recovery path exists in the format; the guide says "test your key against `verify --key` before trusting the schedule" (§7). Testable: destroy/replace the key, assert `restore` refuses with a distinct error and `data_dir` is untouched (this is the P3 test with a missing/wrong provider).
* **P7 Throughput budget.** Encrypted copy throughput on the CI runners is within a stated factor of the plaintext copy on the SAME runner (paired measurement in one test, not a bench harness): PROPOSED budget — encrypted wall time ≤ 2× plaintext wall time for a fixed 64 MiB fixture, calibrated once in CI and pinned in the test (9/Q10; AES-256-GCM with AES-NI is gigabytes-per-second, the honest expectation is ~1.0-1.3×, the 2× bound leaves CI-runner noise headroom).
* **P8 Residuals (stated, not solved).** (a) A valid OLD copy can be restored onto the server by anyone holding the key — backup authentication does not order copies in time; the guide's procedure ("restore the copy you meant") covers it; R2b's consistency point and the restore stamp gate (`restore.rs:180`) give the operator the epoch of what they are about to swap in. (b) Sizes and timestamps leak (2.2) — accepted by the release plan's own header-fields list (`02-online-backup-and-encryption.md:100-102`). (c) The key file on the server host is inside the trust boundary of the server itself (`02-online-backup-and-encryption.md:107` — "компрометация сервера раскрывает и ключ"); the recipient public-key mode is the future answer (9/Q2).

## 3. The scheme (PROPOSED)

### 3.1 Envelope keys

* **DEK** (data key): 32 fresh random bytes per backup (`try_random_bytes`), held only in `Zeroizing<[u8; 32]>` for the duration of the backup.
* **KEK** (operator key): 32 bytes, from a key provider (§4). For a key FILE the bytes are the decoded hex of the file's single 64-hex-char line; for a PASSPHRASE provider (optional provider, default off — the release plan's "Пароль" row, `02-online-backup-and-encryption.md:108`) the KEK = `argon2id(passphrase, salt, KdfParams)` with the salt and params stored in the public header (`crypto.rs:227-242` reuses the exact SCRAM parameter type).
* **Wrap**: `wrapped_dek = AES-256-GCM(KEK, nonce_wrap, DEK, aad = "SHB1-wrap" ‖ scheme ‖ kdf_params ‖ key_id ‖ backup_id ‖ created_at)`, 12-byte random `nonce_wrap` stored in the header. Unwrap failure = wrong key → P3. The wrap AAD does NOT include anything mutable later (container length, file counts) — rotation rewrites only the header (4.4) without touching the container.
* **`backup_id`**: 16 random bytes in the header, generated per backup; it domains the wrap AAD and the container records so two backups under the same key never share AAD even with equal timestamps.
* **`key_id`** = first 8 bytes of `HKDF-SHA256(KEK, salt = backup-scoped zero salt, info = "SHB1-key-id")`, hex — an identifier only; it is not the KEK hash and leaks nothing usable (the KEK is random 32 bytes; for passphrase KEKs it does enable offline passphrase guessing for someone holding the header — the same trade-off as any KDF-header format, mitigated by Argon2id cost and stated in the guide).

### 3.2 Why AES-256-GCM chunked, and the limits

AES-256-GCM is already in the graph and already wrapped (`crypto.rs:344-471`). GCM imposes per-(key, nonce) limits: with 96-bit nonces and our construction the per-nonce plaintext is one 1 MiB chunk (≪ the 2^39−256-bit ≈ 64 GiB GCM single-nonce limit), and per-key the construction below derives a fresh subkey per file, so no key ever approaches invocation or data bounds for any realistic backup. The design does NOT implement a new primitive: chunking, nonces, AAD and framing are this document's format decisions (E1, E4), implemented with the existing wrappers (pre-scheduled `aes256gcm_cipher` per file subkey, `crypto.rs:401-403`, plus the `_with_cipher` variants `:406-441`).

### 3.3 Payload container: frames, chunks, nonces

The container `payload/payload.bin` is a sequence of FRAMEs, one per backed-up file, in the order recorded by the inner manifest (3.5):

```
frame        = frame_header ‖ chunk* (final_flag set on the last chunk)
frame_header = magic "SHB1F" (5) ‖ u16 frame_version(=1) ‖ u32 file_id
             ‖ salt(16) ‖ u64 plaintext_len ‖ u32 chunk_size
chunk        = ciphertext(≤ chunk_size) ‖ tag(16)
```

* `frame_header` is plaintext inside the container but AEAD-authenticated: the AAD of EVERY chunk of that frame is `frame_header ‖ u32 chunk_index ‖ u8 final_flag`. Any header edit is caught by the first chunk's tag.
* **File subkey**: `file_key = HKDF-SHA256(DEK, salt = frame salt, info = "SHB1-file" ‖ file_id)`. The salt is fresh random bytes per (file, write attempt): if the copy engine re-copies a mutable file (R2a's seal-barrier re-copy, `online-backup.md` 4.2 E) or a retry restarts a frame, the new attempt generates a NEW salt → NEW subkey → the nonce sequence restarts under a different key. Nonce reuse across attempts is therefore structurally impossible (E3), which is the one GCM hazard a chunked streaming design must actively prevent.
* **Nonce** (12 bytes): `u64 chunk_index` big-endian (bytes 0-8, starts at 0) ‖ `0x000000` ‖ `final_flag` (byte 11: 0x00 regular, 0x01 final). Uniqueness per file key = unique counter; cross-file = distinct subkeys; the final-flag byte doubles as a domain separator binding the LAST chunk to its position — a chunk swapped with the final chunk fails both nonces' tags.
* **Truncation**: dropping the last chunk removes the `final_flag` chunk — no authenticated final chunk exists → refuse. Dropping a middle chunk misaligns counters → tag failure. Reordering → tag failure. Empty file: `plaintext_len = 0`, encoded as a single final chunk over empty plaintext (a lone 16-byte tag) — uniform handling, no special case.
* **Chunk size**: 1 MiB plaintext, matching `HASH_STREAM_BUFFER_SIZE` (`backup.rs:51`); the final chunk may be short. Public in the header (needed for keyless structural checks; leaks only the padding granularity).
* **Random access**: any chunk is independently decryptable/verifiable from (DEK, frame_header, chunk_index) — restore streams sequentially, but a future inspector or R2b replay tooling can seek without reading the container.

### 3.4 On-disk layout of an encrypted copy

Extends the reader rule of `online-backup.md` 4.6 without changing the plaintext format:

```
<to>/<YYYYMMDD_HHMMSS>/
├── backup.meta.json          # PUBLIC header (3.4.1) — the 4.6 extension point, encryption ≠ "none"
└── payload/
    └── payload.bin           # frames (3.3) ‖ encrypted inner manifest (3.5)
```

* NO `manifest.json` and no `format.stamp` copy exist in plaintext on an encrypted copy: the v2-shaped manifest (names, sizes, plaintext SHA-256, `format_epoch`, `binary_version`, R2a `consistency` fields, `kind`) IS the inner manifest, encrypted (E2). The stamp epoch travels inside the encrypted manifest; the restore stamp gate for encrypted copies runs after decryption, on the decrypted epoch (5.2). This is a deliberate, stated deviation from a loose reading of 4.6 (which kept `manifest.json` visible): the release plan requires "имена файлов и манифест с хэшами внутри зашифрованной части" (`02-online-backup-and-encryption.md:98-99`), and a visible manifest with plaintext hashes would leak the file tree — 4.6's own `payload/`-as-opaque reader rule is honored by making the whole payload opaque.
* 3.4.1 `backup.meta.json` — the public header (exact field set; nothing else public):

```
{
  "scheme": "shamir-backup-crypt-v1",
  "format_version": 1,
  "created_at_unix_ns": ...,          // public per release plan (timestamps allowed)
  "backup_id": "<16 bytes hex>",
  "key_id": "<8 bytes hex>",
  "kdf": { "type": "none" | "argon2id", "memory_kb": .., "iterations": .., "parallelism": .., "salt": "<hex>" },
  "wrap": { "nonce": "<12 bytes hex>", "wrapped_dek": "<32+16 bytes hex>" },
  "container": { "chunk_size": 1048576, "content_len": <u64> }
}
```

`content_len` is the exact expected container byte length — a keyless structural check (`verify` without a key, E11) can detect truncation/growth but not tampering.

### 3.5 The inner manifest (authenticated binding)

The container ends with one AEAD record under a domain-separated subkey
`manifest_key = HKDF-SHA256(DEK, salt = header backup_id, info = "SHB1-manifest")`,
nonce `0u64 ‖ 0x000000 ‖ 0x01` (single record), plaintext = the v2-shaped
manifest JSON (1.3), AAD = a canonical byte string binding
`scheme ‖ backup_id ‖ key_id ‖ kdf ‖ container.content_len ‖ created_at_unix_ns`
(E5). Consequences:

* File ORDER, per-file `plaintext_len` and the frame↔name↔hash mapping are committed: a frame moved to another position, a file substituted by another file's frames, or a manifest edited — all fail the record tag or the per-chunk tags.
* The R2a consistency point and stamp epoch are inside the same authenticated record: the header/manifest pair cannot be mixed and matched across copies.
* The plaintext SHA-256 per file (the v1 entry shape, `backup.rs:155-165`) is retained inside the manifest — after decryption, restore re-hashes the plaintext files it staged and re-checks them, so the decrypted output satisfies the SAME integrity property as a plaintext v1 snapshot (`verify_manifest` semantics applied post-decrypt), not just AEAD tags.
* Manifest size cap: the manifest body MUST decode to ≤ 16 MiB (E12; writer refuses to produce a bigger one, reader refuses a bigger record). Today's writer already accumulates all entries in RAM before writing (`backup.rs:330-341`), so a cap is not a regression — it is a new bound where none existed.

### 3.6 Streaming shape and memory (P5)

Backup encrypt loop per file: read 1 MiB source chunk (fixed buffer) → AEAD-seal with the frame's pre-scheduled cipher → write ciphertext+tag. No second plaintext buffer, no whole-file reads; the same 1 MiB discipline as `hash_file_streaming` (`backup.rs:48-72`). Peak memory = chunk buffer + one frame-header struct + the manifest accumulation (capped, 3.5) + one pre-scheduled cipher (~ round-key schedule). Plaintext hashes are computed in the SAME pass (SHA-256 over the chunk before sealing) — no extra read of the source. Restore mirror: read chunk → verify+open → hash → write plaintext into the staging dir.

## 4. Keys

### 4.1 Providers

A small trait (PROPOSED, `shamir-sync`, §7 PR1): `async fn kek(&self, key_id_hint: Option<&str>) -> Result<Zeroizing<[u8;32]>, KeyProviderError>` plus `fn key_id(&self) -> Result<String, _>`.

| Provider | Config | Behaviour |
|---|---|---|
| **file** (DEFAULT) | `[backup] key_file = "<path>"` | Reads the 64-hex-char key file; refuses missing/unreadable/malformed. Created by `backup-key generate` (4.2). |
| **env** (opt-in) | `[backup] key_env = "VARNAME"` | Reads `std::env::var_os(VARNAME)`; hex-decodes 32 bytes; zeroizes the OS-string buffer after decode. Never from argv (process lists leak argv). Documented hazard: environment exposure to child processes and crash dumps; intended for CI/dev, not production defaults. |
| **hook** (typed, off by default) | `[backup] key_hook = "<registered name>"` | A compiled-in `trait BackupKeyProvider` registered by the EMBEDDING application (like `meta_port`-style ports, `server/shamir-sync/src/meta_port/`); resolves key id → KEK (unwrap-by-id). NO shell-out: an external KMS integration is the embedder's code, not a subprocess the database spawns. Disabled unless configured; no built-in providers. |
| passphrase | `[backup] passphrase_*` or `--key-passphrase` prompt | Optional convenience provider; KEK via Argon2id (3.1); header carries salt+params. Off by default (automation needs a stored secret either way — the release plan's own remark, `02-online-backup-and-encryption.md:108`). |

Default when NOTHING is configured: mode `off` behaves exactly as today (plaintext copy, v1/v2 manifest — 5.1).

### 4.2 Key generation and refusal

* `shamir-server backup-key generate --file <path>` (PROPOSED subcommand): 32 bytes from `try_random_bytes`, hex-encoded, written through the file-secrecy helper (4.5), never echoed to stdout beyond the path and key id; prints the key id for inventory.
* Refusal matrix: mode `required` + no provider configured → backup and restore refuse with a distinct error naming the mode (fail closed); mode `auto` + no provider → plaintext allowed (today's behaviour); explicit `--plaintext` override → only accepted in `auto`, refused in `required` (E7; release plan `02-online-backup-and-encryption.md:120-122`).

### 4.3 Hygiene

* All key/DEK buffers are `Zeroizing`; provider errors and Debug outputs never contain key bytes — the redacted-Debug precedent of `TokenKey` (`server_meta.rs:186-190`) and `ServerSecrets` (`config.rs:37-44`).
* Logs, metrics and audit record the `key_id` ONLY (E9); the encryption module contains no `tracing` call that can receive key material (source-level test guard in the style of `shamir-lang`'s dependency scan, listed in §6).
* `constant_time_eq` (`crypto.rs:193-195`) for any key-id comparison during unwrap-by-id.

### 4.4 Rotation (re-wrap, E8)

* `backup-key rewrap --copy <snapshot_dir> --from-key <old> --to-key <new>`: unwraps the DEK with the old KEK (AEAD tag check), re-wraps under the new KEK with a fresh wrap nonce and new `key_id`, rewrites ONLY `backup.meta.json` (atomic write, same-dir tmp + rename + fsync — the `write_manifest` durability precedent, `07-operations.md:921-922`). The container, the inner manifest, all ciphertext — untouched. A copy re-wrapped under the new key verifies and restores with the new key alone.
* Properties: re-wrap changes zero payload bytes (testable byte-identity of `payload.bin` before/after); the old key, once compromised, decrypts every copy still wrapped under it — rotation is forward protection for NEW copies plus an operator-driven re-wrap campaign for existing ones; a re-wrap of a copy the attacker has already exfiltrated does not un-leak it (residual, stated in the guide).
* Server key rotation scheduling (when to rotate) is R2d territory — boundary note only.

### 4.5 Key-file permissions through `shamir-private-dir` (E13)

PROPOSED extension of `foundation/shamir-private-dir` (new functions beside the existing directory pair, `lib.rs:27-30`):

* `create_private_file(path)` — Unix: create with mode `0600` via `OpenOptionsExt::mode`, verify owner = euid and `mode & 0o077 == 0` (mirroring `unix.rs:30-46`'s checks for a file); Windows: `CreateFileW` with a `D:P(A;;FA;;;<sid>)` SECURITY_ATTRIBUTES from the existing `OwnerOnlySecurityDescriptor` pattern (`windows.rs:46-51,263-312`), verify by descriptor walk.
* `verify_private_file(path)` — same invariants at every read (the crate's own "verify at every open" doctrine, `lib.rs:8-11`).
* Scope note: the current Unix verify checks the FINAL component only (`unix.rs:30-46`); parent-directory traversal hardening stays the operator's documented duty (`data-protection.md` 1.5, `:105-129`) — unchanged by this design.
* The direct workspace edge `shamir-sync → shamir-private-dir` is new (shamir-sync today depends on security/connect/tunables/collections/db/query-types/tx/types/client/transports/fjall-stack — `server/shamir-sync/Cargo.toml:13-52`; `shamir-private-dir` is not among them). It adds NO new lockfile package (the crate is already a workspace member). Alternative without the edge: place the key-file read/write helpers in `shamir-server` (which can add the same edge) — same class of decision, worse cohesion. Default: accept the edge (9/Q1; release-plan principle 4, `README.md:49-51` — "зависимости не добавляются без отдельного решения", hence owner sign-off).

## 5. What "automatic" means

### 5.1 Modes and defaults (E7)

New optional top-level config block (strict-schema consequence: binaries older than the feature refuse a config carrying it — `config.rs:103-104`; documented in the guide upgrade note, 9/Q6):

```
[backup]
encryption = "off"            # "off" | "auto" | "required"   (default "off")
key_file = "/etc/shamir/backup.key"   # with encryption != "off"
# key_env = "SHAMIR_BACKUP_KEY"       # alternative to key_file
# plaintext_override = true           # allow --plaintext in "auto" (default true)
```

* `off` (default): today's behaviour bit-for-bit — plaintext copy, plaintext manifest.
* `auto` + key configured: EVERY copy (offline CLI and, once R2a lands, the online admin operation — the server-side op reads the same config block) is encrypted; a plaintext copy requires the explicit `--plaintext` command flag (release plan `02-online-backup-and-encryption.md:120-121`).
* `required`: plaintext copies refuse outright (`--plaintext` included); a missing/unreadable key refuses the backup AND is a boot-time configuration validation error surfaced early (config `validate()` extension, `main.rs:304`).

The offline CLI already loads the config for every subcommand (`main.rs:303-304`), so `backup --to` picks the block up with no new plumbing; `restore --from` likewise resolves its key provider from config, with a `--key-file` CLI override for off-host recovery (§7 guide flow).

### 5.2 Restore detection and dispatch (E10)

`restore --from <dir>` inspects the snapshot root:

| Snapshot shape | Behaviour |
|---|---|
| `manifest.json` present (v1 or v2) | legacy/plaintext path — exactly today's sequence: `verify_manifest` (`restore.rs:174`) → stamp gate (`:180`) → stage (`:183-214`) → swap (`:251-321`). Unchanged. |
| `backup.meta.json` present | encrypted path: resolve provider → unwrap DEK (P3 checkpoint BEFORE staging) → keyless structural check (sizes) → authenticated full check (container tags + inner manifest) → THEN stage: stream-decrypt frames into the atomically-created stage dir (`restore.rs:203` analogue) → re-hash staged plaintext against the inner manifest (3.5) → stamp gate on the DECRYPTED epoch → ticket invalidation + marker + swap, all as today from `restore.rs:226` onward. |
| neither file | refuse (today's `ManifestMissing` analogue; never adopt an unknown directory) |

Old-binary behaviour on an encrypted copy: an older binary sees no `manifest.json` → its `verify_manifest` fails `ManifestMissing` (`backup.rs:87,413-415`) → refuse, nothing written. Fail-closed by the existing code, no special case needed.

### 5.3 Verify of an encrypted copy (E11)

New offline `verify` subcommand (the first CLI for verify — today it is library-only, §1.1):

* WITHOUT a key: parse `backup.meta.json`, check the scheme/version fields, check `payload.bin` exists with exactly `content_len` bytes, check frame-header structure walks to the declared end. Detects truncation, deletion, gross corruption. CANNOT detect tampering — stated honestly; the guide says so next to the command.
* WITH `--key-file` (or config provider): additionally authenticate every chunk tag, the frame headers, the inner manifest record, re-check the manifest's internal binding (3.5), and re-derive per-file plaintext SHA-256 by decrypting (streaming, P5 memory). This is the release-plan acceptance "Повреждение любого байта копии обнаруживается проверкой" (`02-online-backup-and-encryption.md:158`) — satisfied by verify-with-key, which is also the guide's recommended scheduled check (§7).
* Plaintext copies: verify runs the existing `verify_manifest` (`backup.rs:411`) unchanged.

## 6. Tests and acceptance (CI only)

All tests run in the PR's CI (`./scripts/test.sh` scopes `@server`, `@storage`, `@e2e`; full tier = Ubuntu/Windows/macOS — the weekly schedule already covers `shamir-server` + `shamir-e2e` on all three OS). Nothing runs locally (CLAUDE.md policy). Per-crate placement: container/codec/crypto units in `shamir-sync` (`src/sync/durability/backup/crypt/tests/` per the tests-directory convention); CLI wiring in `shamir-server`; end-to-end backup→transport→restore→boot in `shamir-e2e` once the online path lands (offline e2e possible immediately).

| # | Test | Property | Crate |
|---|---|---|---|
| 6.1 | Round trip: small fixture backup with key → verify-with-key → restore → boot → content equality | P1, E2 | shamir-e2e |
| 6.2 | Tamper matrix: flip 1 byte in (a) header JSON, (b) wrapped DEK, (c) chunk i of file k, (d) the final chunk, (e) frame header, (f) inner manifest; plus truncate container, append trailing junk, delete a chunk, duplicate a chunk, reorder two frames, add an extra payload file. Each: restore AND verify-with-key refuse; `data_dir` and stage dir untouched | P2 | shamir-sync (unit) + shamir-e2e (restore) |
| 6.3 | Wrong key: well-formed but different key file → refuse before stage-dir creation (assert sibling absent) | P3 | shamir-sync + shamir-server |
| 6.4 | Missing key under `required` (backup and restore refuse); `--plaintext` under `required` refused; `--plaintext` under `auto` allowed; `off` unchanged vs today's snapshot format (v1 byte-compat) | E7 | shamir-server |
| 6.5 | Rotation: create copy under K1 → `rewrap` to K2 → byte-identity of `payload.bin` preserved → verify+restore with K2 green, with K1 refused (after rewrap) | E8 | shamir-sync |
| 6.6 | Large stream: 256 MiB synthetic single file through backup+restore completes; peak payload-path allocation stays ≤ chunk buffer + manifest cap (allocation hook) | P5 | shamir-sync |
| 6.7 | Empty file, file of exactly chunk_size, file of chunk_size+1 (frame edge cases); 0-file and single-file manifests | 3.3 | shamir-sync |
| 6.8 | Paired throughput: 64 MiB fixture copied plaintext vs encrypted on the same runner in one test; assert encrypted wall ≤ 2× plaintext (PROPOSED budget, calibrated once, pinned) | P7 | shamir-server integration |
| 6.9 | Three OS: the §6 suites run in the full-tier matrix (Windows path/secrecy-ACL code paths, Unix mode bits, macOS parity) | all | CI matrix |
| 6.10 | Hygiene guard: source scan asserts no `tracing`/`log`/`println` call site in the encryption module can receive `Zeroizing`/key-typed values; Debug of every key type redacted | E9 | shamir-sync |
| 6.11 | Old binary on encrypted copy: simulate by pointing legacy `verify_manifest` (`backup.rs:411`) at an encrypted fixture → `ManifestMissing` refusal | E10 | shamir-sync |

## 7. Implementation plan (≤ 3 PR-sized steps)

1. **Format + keys library** (`shamir-sync`, `shamir-private-dir`): the container codec (frames/chunks/nonces/AAD, 3.3), header + inner-manifest encode/decode with preserved-unknown keys (3.4, 3.5), key-provider trait + file/env providers (4.1), the `shamir-private-dir` file-secrecy functions (4.5), units 6.2/6.5-6.7/6.10. NO CLI, NO config, NO behaviour change of `backup()`/`restore()`. Costs declared to rust-guard: new files under the durability tree (folder budget per `online-backup.md` 4.1's regroup — the online module's `backup/` folder is the natural home for `crypt/`; if R2a has not landed, the same regroup is executed by THIS PR first), the new workspace edge `shamir-sync → shamir-private-dir`, and reuse of `shamir_connect::common::crypto` (existing edge, `Cargo.toml:15`).
2. **Wiring: config + offline CLI + rotation + verify** (`shamir-server`): `[backup]` config block with `off/auto/required` (5.1), `--plaintext` override, encrypted branch of `backup` and `restore` (5.2 dispatch, P3 checkpoint), new `verify` and `backup-key generate`/`rewrap` subcommands (5.3, 4.2, 4.4), tests 6.3/6.4/6.8, and the operations-guide section (below). Server boots refuse `required`-without-key early (`main.rs:304`).
3. **Online integration + e2e** (`shamir-sync` online module, `shamir-server`, `shamir-e2e`): hook the encryption stage into the R2a copy engine (encrypt-on-write in steps C/D/E of `online-backup.md` 4.2, fresh salts per re-copy pass — E3 is what makes this safe), `backup.meta.json` in the online snapshot layout per 4.6's reader rule, end-to-end tests 6.1/6.2-restore/6.9 on the three OS, and the release-gate check from `README.md:102-103`. Ordering note: if R2a lands first, PR3 is pure integration; if R2c lands first (this design first, as the release plan's wave ordering allows — README.md:84-85 puts R2c in wave 3 beside R2a), PR1/PR2 stand alone on the offline path and PR3 activates the online path.

**Operations guide** — extend `docs/guide-docs/guide/07-operations.md` `## 8. Backup` (`07-operations.md:856`) with a `### Backup encryption (R2c)` subsection: generating and storing the operator key (`backup-key generate`, file permissions via private-dir, 0600/one-ACE), the three modes and their config lines, what the public header reveals (2.2) and what it hides, `verify` with and without a key and WHY keyless verify is not tamper detection (5.3), restore flow incl. `--key-file` on a clean machine, rotation procedure and its limits (4.4), key-loss = copy-loss (P6) and the "test your key" routine, the old-binary fail-closed note (5.2), and the R2b/R2d boundary sentences. (Same guide file the release gate names at `README.md:107-108`.)

## 8. Boundaries with the other directions

1. **R2a (online backup)** — accepted design, unchanged. This design consumes exactly its 4.6 extension point (`online-backup.md:226-236`) and adds one constraint R2a's copy engine must honor: encrypt-on-write with a fresh frame salt per (re)write attempt (E3) and no plaintext spill to the destination (P4). R2a's `backup.meta.json` placeholder value `encryption: "none"` becomes the header document of 3.4.1 on encrypted copies; on plaintext copies R2a's v2 manifest stays exactly as R2a defined it.
2. **R2b (point-in-time)** — the container's per-chunk random access (3.3) and the inner manifest's per-repo consistency positions (3.5) are the anchors R2b replay tooling needs; no R2b design is attempted here. Boundary: R2b reads encrypted containers through the same decrypt API; it never gets a keyless plaintext view.
3. **R2a secret-exclusion requirement** (`02-online-backup-and-encryption.md:67-69` — server secrets excluded from copies by default, inclusion only into encrypted copies) is an R2a copy-scope decision; R2c supplies the precondition (an encrypted copy exists) and otherwise changes nothing about what is copied.
4. **R2d (schedule/retention)** — key-rotation SCHEDULING and prune of re-wrapped vs original copies are R2d policy; the re-wrap TOOL of 4.4 is R2c.

## 9. Open questions (each with a default)

* **Q1. New direct workspace edge `shamir-sync → shamir-private-dir`** (4.5). Default: accept (internal foundation crate, no new lockfile package, no new external dependency); alternative — host the key-file helpers in `shamir-server` with the same edge there.
* **Q2. Recipient public-key mode** (`02-online-backup-and-encryption.md:109-116` — server encrypts only, private key off-host; needs a KEM/HPKE-style dependency NOT in the graph). Default: NOT in R2c; file mode ships; revisit as the follow-up owner decision the release plan already anticipates (`README.md:118-121`).
* **Q3. Compression before encryption** (`02-online-backup-and-encryption.md:136-137`). Default: none in R2c — a compressor is a new dependency and grows the attack surface (post-decompression parsing) for a format whose payload is mostly already-LZ4-compressed fjall pages (`data-protection.md:29`).
* **Q4. AEAD alternative XChaCha20-Poly1305** (192-bit random nonces, no counters). Default: AES-256-GCM per E1 (zero new packages); XChaCha noted as the owner-decision alternative if the counter construction is ever judged too delicate — it would be a new `chacha20poly1305` package (absent from `Cargo.lock`), per the release-plan dependency rule.
* **Q5. Passphrase provider in the first PR** (4.1). Default: trait + file/env/hook ship; passphrase provider ships with PR2 only if the owner wants it — the automation story (the actual requirement) always needs a stored secret, so file mode is the operative default.
* **Q6. Config schema migration friction** (`config.rs:103-104` strict schema: old binaries refuse a config carrying `[backup]`). Default: accept and document the upgrade order (roll binaries before adding the block); alternative — a sidecar config file for backup settings (rejected as a second config surface).
* **Q7. Rotation tool surface** (4.4). Default: offline CLI `backup-key rewrap` per copy dir; alternative — a multi-key ring on restore (restore tries configured key ids) so copies re-wrap lazily; deferred until an owner asks for it.
* **Q8. Encrypted copies and the v2 plaintext manifest** (3.4 — no `manifest.json` on encrypted copies, deviation from the loose 4.6 reading). Default: as E2 (release-plan mandated); if the owner prefers a visible EMPTY marker `manifest.json` for tooling that expects one, it would carry only `{ "format_version": 2, "encryption": "external" }` — cosmetic, needs no format change.
* **Q9. Inner-manifest size cap** (3.5, E12). Default: 16 MiB body cap (order-of-magnitude above any realistic catalogue: ≥ 100k files with long paths); revisit only if a deployment ever hits it — the writer's error names the cap.
* **Q10. Throughput budget** (P7). Default: encrypted ≤ 2× plaintext wall time on the same CI runner for the 64 MiB paired fixture; calibrate once in CI when 6.8 first runs and pin the measured factor.
* **Q11. `key_env` provider shipped at all?** (4.1 — environment exposure hazard). Default: ship opt-in (documented for CI/dev), never default; drop it entirely if the owner prefers a smaller surface.

## Findings against other designs

1. `online-backup.md` 4.6 sketches `backup.meta.json = { encryption: "none", engine: "copy+wal-replay" }` (`online-backup.md:233`) — this design keeps that exact file name and reader rule, extends the object per 3.4.1, and (per E2/Q8) removes the visible manifest from encrypted copies, which 4.6's prose did not anticipate; the release plan's names-and-hashes-inside rule (`02-online-backup-and-encryption.md:98-99`) decides the conflict.
2. `docs/guide-docs/guide/07-operations.md:885` cites `crates/server/shamir-server/src/backup.rs` as the module doc carrying the "Future enhancement (P2)" comment — no such file exists; the module is `server/shamir-sync/src/sync/durability/backup.rs` (re-exported at `server/shamir-server/src/lib.rs:30` and dispatched at `main.rs:371-372`). Stale guide citation, listed here, not edited by this document.
3. The release plan's R2c dependency row says R2c depends on "R2a (формат копии)" (`README.md:63`) — confirmed by 8.1: the encrypted layout is defined against the 4.6 reader rule, and PR3 (§7) is the only online-dependent step; PR1/PR2 stand alone on the offline path.
4. `data-protection.md` 1.1 documents the delegated at-rest model and even pre-registers this design's premise ("Backups / snapshots / replicas — same requirement", `data-protection.md:84`) — R2c moves backups from "operator must encrypt the volume" to "the database encrypts the copy", which is exactly the README principle-3 split (`README.md:43-48`); no contradiction, the scopes are disjoint (data dir vs. leaving-the-machine).
