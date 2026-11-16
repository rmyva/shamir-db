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
`docs/dev-artifacts/release-1/02-online-backup-and-encryption.md:88-90`).

This design specifies envelope encryption of backup copies: a fresh random
32-byte data key (DEK) per backup, wrapped with an operator key (KEK); the copy
payload becomes one opaque encrypted container file; file names, the file list
and all hashes live INSIDE the ciphertext. The public header exposes the scheme
id, format version, KDF parameters, key id, wrapped DEK, timestamp and container
length; plaintext frame headers expose structured frame boundaries, file count,
per-file sizes, salts, file ids and chunk layout. This metadata exceeds the
release plan's public-field list (`02-online-backup-and-encryption.md:107-108`);
leakage requires owner approval under Q13 and is not claimed as accepted. The
plan's names-and-hashes-inside requirement remains met. All primitives
(AES-256-GCM, HKDF-SHA256, SHA-256, Argon2id, OsRng, zeroize) are already in the dependency graph and most are
already wrapped by the public API of `shamir-connect`
(`net/shamir-connect/src/common/primitives/crypto.rs:352,375,401,202`), which
`shamir-sync` already depends on (`server/shamir-sync/Cargo.toml:15`). No new
crates.io package and no new external dependency is introduced.

Decisions (owner-level ones are repeated in section 9 with defaults):

| # | Decision | Where |
|---|---|---|
| E1 | AEAD = AES-256-GCM through the existing `shamir-connect` public wrappers; streaming chunk construction defined here (no new crypto primitive package; workspace-edge question is E13/Q1) | 3.2 |
| E2 | Encrypted copy = one opaque container `payload/payload.bin` + public header `backup.meta.json`; NO plaintext `manifest.json` on encrypted copies — the v2-shaped manifest moves inside the ciphertext (stated deviation from the loose reading of `online-backup.md` 4.6; required by the release plan "names and hashes inside the encrypted part") | 3.4 |
|| E3 | Per-file random 16-byte salt derives each HKDF-SHA256 subkey; for `a` attempts encrypting the same file under one DEK, salt-collision probability is approximately `a(a-1)/2^129`, not zero or a GCM security proof. Independent backup DEK collisions are negligible, not impossible; retries require fresh salt and resume with a persisted DEK is forbidden. | 3.3, Q14 |
| E4 | Fixed 1 MiB chunks; proposed nonce uses a 64-bit chunk counter and final flag. AAD is intended to bind frame header, chunk index and final flag. Exact width/endian encoding, codec framing and GCM limits remain OPEN (Q14/Q15). | 3.3 |
| E5 | Inner manifest is authenticated as a terminal record; AAD binds only rotation-stable public fields. Exact record, encoding and mapping stay OPEN under Q15; exclude `key_id` and KDF metadata so rewrap can change them. | 3.5, Q15 |
| E6 | Operator key sources: key file (default), environment variable (opt-in, documented hazard), external key-provider hook (typed trait, no shell) | 4.1 |
| E7 | Modes `off` / `auto` / `required` in a new optional `[backup]` config block; default `auto`; `auto` encrypts when a provider exists and retains legacy plaintext when none exists; explicit `off` plus any provider is a config error; `required` refuses to create plaintext copies and requires a key for backup/boot validation, while legacy plaintext recovery remains allowed | 4.1, 5.1, 5.2 |
| E8 | Rotation = re-wrap only: `backup-key rewrap` unwraps a copy's DEK with the old key and re-wraps with the new; the container is never rewritten | 4.4 |
| E9 | Key hygiene: zeroizing key types, redacted Debug, key id (not key material) in logs/metrics/audit; key files created and verified through a PROPOSED file-secrecy extension of `shamir-private-dir` | 4.3, 4.5 |
| E10 | `restore`/`verify` detect encryption from the header; wrong key refuses BEFORE the first staged byte is written; a legacy copy (plaintext manifest) restores as today; an encrypted copy on an OLD binary fails closed at `verify_manifest` | 5.2, 5.3 |
| E11 | `verify` without a key performs structural checks only; tamper detection REQUIRES the key (authenticated verify) — stated honestly against the release-plan acceptance | 5.3 |
|| | E12 | Bounded memory: O(chunk + capped serialized manifest), accounting for separate chunk-sized input/output buffers, tags and bounded decoded/index overhead under entry/path/depth/count caps; 16 MiB serialized-body cap, not a total-heap cap (3.5, 3.6, Q9) | 3.5, 3.6, Q9 |
|| | E13 | Key-file helpers: `shamir-private-dir` currently has directory-only helpers; using it for file helpers requires a new approved `shamir-sync → shamir-private-dir` edge; `shamir-server` also lacks a current direct edge. Owner decision pending (Q1). | 4.5, Q1 |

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
* Manifest v1: `Manifest { format_version: u32, created_at_unix_ns, files }` (`backup.rs:168-173`), const `MANIFEST_FORMAT_VERSION = 1` (`backup.rs:176`); entries `ManifestFileEntry { path, sha256, size_bytes }` with forward-slash normalization (`backup.rs:155-165`, `:398`). Written pretty-printed JSON (`backup.rs:344`), file synced `:354-356` per the F-12 doc `:346-352`; the separate destination-directory fsync is F-19 (`:201-217`, call `:250`).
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
| Hash | `sha2 0.10.9` / `0.11.1` | `Cargo.lock:3388-3396, 3399-3407` | `shamir-sync` directly (`Cargo.toml:41`); used by `hash_file_streaming` (`backup.rs:40,61`) |
| CSPRNG | `getrandom 0.2.17/0.3.4/0.4.3`, `rand 0.8.6/0.9.4/0.10.3` | `Cargo.lock:1535-1569, 2784-2813` | `shamir-connect` (`Cargo.toml:32`) |
| Memory hygiene | `zeroize 1.8.2` | `Cargo.lock:5823-5829` | `shamir-sync` directly (`Cargo.toml:43`); `shamir-connect` (`Cargo.toml:31`) |
| TLS stack | `ring 0.17.14` (via rustls) | `Cargo.lock:2997-3008` | transitive |
| Fast hash (non-crypto) | `blake3 1.8.5` | `Cargo.lock:459-470` | transitive (fjall) — NOT used for anything below |

`chacha20poly1305` is NOT in `Cargo.lock` (verified by lockfile grep) — an XChaCha-based container would be a NEW package and is only noted as the owner-decision alternative (9/Q4). `shamir-sync` does NOT directly depend on `aes-gcm`/`hkdf`/`rand` today (`server/shamir-sync/Cargo.toml:13-52`) — but it does not need to: the wrappers it needs are already public in `shamir-connect`:

* `shamir_connect::common::crypto` is public: `pub mod common` (`net/shamir-connect/src/lib.rs:23`) → `pub use primitives::{crypto, ...}` (`net/shamir-connect/src/common/mod.rs:17`) → `pub mod crypto` (`net/shamir-connect/src/common/primitives/mod.rs:3`).
* `aes256gcm_encrypt` / `aes256gcm_decrypt` (`crypto.rs:352-392`, nonce+AAD API, tag appended), `aes256gcm_cipher` + `_with_cipher` pre-scheduled variants (`crypto.rs:401-441`), in-place detached-tag decrypt (`crypto.rs:456-468`), `pub use aes_gcm::Aes256Gcm as Aes256GcmCipher` (`crypto.rs:470-471`).
* `hkdf_sha256(ikm, salt, info, out)` (`crypto.rs:202-207`).
* `try_random_bytes` (OsRng, propagates entropy failure; `crypto.rs:104-119`; legacy panicking wrapper `random_bytes` at `:62-73`).
* `argon2id(password, salt, &KdfParams)` returning `Zeroizing<[u8;32]>` (`crypto.rs:227-242`) — the passphrase-mode KDF, same parameter type the server already uses for SCRAM (`KdfParams`, defined at `common/primitives/kdf_params.rs:11`, imported at `crypto.rs:13`).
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
* Release-plan acceptance for R2c (`docs/dev-artifacts/release-1/README.md:102-103`): "при заданном ключе каждая копия зашифрована, восстановление с неверным ключом отклоняется до записи первого файла"; section 6 (`02-online-backup-and-encryption.md:161-172`) adds tamper-refusal, re-wrap without re-encryption, and guide coverage.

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
OLD-but-valid copy onto a restored server — AEAD authentication establishes that ciphertext was produced by someone possessing the key, not the operator's identity, a signature, or WHEN the operator should want the copy; that stays an operator-procedure concern, stated as a residual (2.3, P8).

### 2.2 What the attacker learns from an encrypted copy (P1)

Public bytes of an encrypted snapshot include `backup.meta.json` (scheme id,
format version, created-at timestamp, KDF parameters, key id, wrapped DEK,
container byte length and chunk size), the container's total size, and the
plaintext frame headers inside the container. File count is the count of
structured frame boundaries parsed by the format, not a count of raw magic-byte
matches in ciphertext. Each plaintext frame header exposes its exact
`plaintext_len`, per-frame salt and `file_id`; the headers and ciphertext lengths
expose chunk layout. The timestamp is a public-header field, not a frame field.
Everything else — file names, tree shape, directory structure, plaintext
hashes, the R2a consistency point and the stamp epoch — is encrypted (E2, E5;
release plan `02-online-backup-and-encryption.md:100-108`). The metadata
(timestamp, sizes, counts and frame details) exceeds the public-field list in
`02-online-backup-and-encryption.md:107-108`; owner approval is pending (Q13).
This design does not claim that the release plan accepted the disclosure or
that the names-and-hashes-inside requirement alone approves it.

### 2.3 Requirements (each testable; test mapping in §6)

* **P1 Confidentiality.** For an attacker holding only the backup files: every plaintext byte of every database file, all file names, the tree shape and plaintext hashes are computationally indistinguishable from random except for the complete public metadata set in 2.2, including frame boundaries, file count, lengths, salts, ids and chunk layout. Testable: structure test asserting the public directory contains exactly `backup.meta.json` + `payload/payload.bin` and nothing else; no other file ever created under the destination during backup (filesystem snapshot before/after).
* **P2 Authenticated-field and payload integrity.** Any modification to authenticated header fields, ciphertext/tag payload, frame mapping, or manifest is rejected. Strict canonical, bounded public JSON is part of the OPEN codec contract (Q15): reject duplicate fields, excessive depth or KDF parameters before Argon2id; no encoding or test pinning is claimed as settled. A fixed corrupted input is fully authenticated and hashed in a preflight pass before staging begins. The second decrypt/hash pass reauthenticates the header, manifest, and every chunk; only authenticated chunks are written. If the source changes between passes, restore aborts, cleans any stage already created, and never swaps/adopts it; the live target remains untouched. This includes path replacement; detecting mutation through the same open inode/handle requires a separate mechanism. Testable: tamper matrix and synchronized between-pass mutation tests.
* **P3 Wrong key refused before first output.** With a wrong (but well-formed) key, restore unwraps the DEK (AEAD tag check, `crypto.rs:375-392` semantics), fails, and returns BEFORE the staging directory is created (before the `restore.rs:183` analogue). Testable: run restore with a wrong key against a live-sized fixture; assert the sibling stage dir does not exist afterwards.
* **P4 No plaintext at the backup destination.** During an encrypted backup, no intermediate plaintext of any database file is ever written under the destination root — encryption is inline in the copy stream (read source chunk → encrypt → write ciphertext chunk), never copy-then-encrypt-in-place. Testable: destination tree contains only the two public artefacts at every checkpoint (P1's snapshot test repeated mid-copy for the offline path; R2a integration inherits it via the copy engine once online lands).
* **P5 Bounded memory.** Peak payload-path heap is O(chunk_size + capped manifest serialization): account for separate chunk-sized input and output buffers plus tags, and bounded decoded/index overhead. The 16 MiB cap applies to serialized manifest bytes, not total heap; decoded JSON and indexes are bounded separately by entry/path/depth/count caps (E12, Q9). Testable: stream a large synthetic file and exercise allocation/bounds hooks.
* **P6 Key-loss behaviour (honest failure).** A lost operator key makes every copy wrapped under it unrecoverable — permanently, by design. No recovery path exists in the format; the guide says "test your key against `verify --key` before trusting the schedule" (§7). Testable: destroy/replace the key, assert `restore` refuses with a distinct error and `data_dir` is untouched (this is the P3 test with a missing/wrong provider).
* **P7 Throughput budget.** A 2× encrypted/plaintext wall-time ratio for a bounded fixed workload is a provisional CI acceptance target, not yet a gating claim: gather repeated paired CI measurements per OS and calibrate before gating. Keep the target unless a review-approved change says otherwise; do not lower a gate after failure. Failure-only diagnostics print measurements; never inflate timeouts to mask regressions.
* **P8 Residuals (stated, not solved).** (a) A valid OLD copy can be restored onto the server by anyone holding the key — backup authentication does not order copies in time; the guide's procedure ("restore the copy you meant") covers it; R2b's consistency point and the restore stamp gate (`restore.rs:180`) give the operator the epoch of what they are about to swap in. (b) Public metadata (2.2) exceeds the release plan's public-field list (`02-online-backup-and-encryption.md:107-108`); Q13 owner approval is pending. No claim is made that disclosure is accepted or required for decryption. (c) The key file on the server host is inside the trust boundary of the server itself (`02-online-backup-and-encryption.md:114` — "компрометация сервера раскрывает и ключ"); the recipient public-key mode is the future answer (9/Q2).

## 3. The scheme (PROPOSED)

### 3.1 Envelope keys

* **DEK** (data key): 32 fresh random bytes per backup (`try_random_bytes`), held only in `Zeroizing<[u8; 32]>` for the duration of the backup.
* **KEK** (operator key): 32 bytes, from a key provider (§4). For a key FILE the bytes are the decoded hex of the file's single 64-hex-char line; for a PASSPHRASE provider (optional provider, default off — the release plan's "Пароль" row, `02-online-backup-and-encryption.md:115`) the KEK = `argon2id(passphrase, salt, KdfParams)` with the salt and params stored in the public header (`crypto.rs:227-242` reuses the exact SCRAM parameter type).
* **Wrap**: `wrapped_dek = AES-256-GCM(KEK, nonce_wrap, DEK, aad = "SHB1-wrap" ‖ scheme ‖ kdf_params ‖ key_id ‖ backup_id ‖ created_at)`, 12-byte random `nonce_wrap` stored in the header. Unwrap failure = wrong key → P3. The wrap AAD does NOT include anything mutable later (container length, file counts) — rotation rewrites only the header (4.4) without touching the container.
* **`backup_id`**: 16 random bytes in the header, generated per backup; it domains the wrap AAD and container records so independently generated backups normally have distinct AAD even with equal timestamps (random collisions remain possible).
* **`key_id`** = first 8 bytes of `HKDF-SHA256(KEK, salt = all-zero, info = "SHB1-key-id")`, hex — an identifier only, stable per key (NOT backup-scoped — one key has one id across all its copies); it is not the KEK hash and leaks nothing usable (the KEK is random 32 bytes; for passphrase KEKs it does enable offline passphrase guessing for someone holding the header — the same trade-off as any KDF-header format, mitigated by Argon2id cost and stated in the guide).

### 3.2 Why AES-256-GCM chunked, and the limits

AES-256-GCM is already in the graph and already wrapped (`crypto.rs:344-471`). Each 1 MiB chunk is a separate AEAD invocation under a per-file HKDF subkey; individual invocations are small, but total blocks/invocations per file and aggregate usage across files and under the wrapping KEK still need approved numeric bounds. Concurrent processes and retries must be included, not assumed independent enough to waive accounting. The random 96-bit wrap nonce also has collision risk under a reused KEK, so it belongs in the aggregate per-KEK budget. Before implementation, Q14 requires security sign-off on numeric per-file and per-KEK limits for GCM blocks/invocations and failed authentication attempts; implementation must enforce approved caps and fail closed. No cap or claim that realistic backups are safe is invented here. The design does NOT introduce a new primitive: chunking, nonces, AAD and framing are format decisions (E1, E4), using the existing pre-scheduled `aes256gcm_cipher` and `_with_cipher` wrappers (`crypto.rs:401-441).

### 3.3 Payload container: frames, chunks, nonces

The container `payload/payload.bin` is a sequence of FRAMEs, one per backed-up file, in the order recorded by the inner manifest (3.5):

```
frame        = frame_header ‖ chunk* (final_flag set on the last chunk)
frame_header = magic "SHB1F" (5) ‖ u16 frame_version(=1) ‖ u32 file_id
             ‖ salt(16) ‖ u64 plaintext_len ‖ u32 chunk_size
chunk        = ciphertext(≤ chunk_size) ‖ tag(16)
```

* `frame_header` is plaintext inside the container but AEAD-authenticated: the proposed AAD for each chunk includes `frame_header`, the chunk index and the final flag (exact fixed-width/endian encoding remains OPEN under Q15). Any header edit is caught by chunk authentication.
* **File subkey**: `file_key = HKDF-SHA256(DEK, salt = frame salt, info = "SHB1-file" ‖ file_id)`. The salt is fresh random bytes per (file, write attempt): if the copy engine re-copies a mutable file (R2a's seal-barrier re-copy, `online-backup.md` 4.2 E) or a retry restarts a frame, the new attempt generates a NEW salt and hence a new subkey. For `a` attempts of the same file under one DEK, the salt-collision probability is approximately `a(a-1)/2^129`; this is a collision estimate, not a guarantee or a complete GCM security bound. Salt MUST come from `try_random_bytes`. Independent backups use independently generated DEKs, so DEK collisions are negligible, not impossible. No persisted-DEK or in-place resume is allowed: after cancellation or crash, start a fresh backup with a fresh DEK and salts; any partial output is invalid. Ciphertext-only temporary frames may be retried, but before publication consolidate them so the final container contains exactly the selected ordered frames, no unreferenced attempts, and no overwritten non-final frame followed by bytes. Concurrent processes, repeated backups and R2a re-copy attempts all remain subject to Q14's approved aggregate GCM limits; randomness alone does not prove those limits.
* **Nonce** (12 bytes): `u64 chunk_index` big-endian (bytes 0-7, starts at 0) ‖ `0x000000` ‖ `final_flag` (byte 11: 0x00 regular, 0x01 final). The counter is unique per file subkey; distinct random file salts make cross-file subkey collisions negligible but possible (3.3). The final-flag byte doubles as a domain separator binding the LAST chunk to its position — a chunk swapped with the final chunk fails both nonces' tags, assuming the approved GCM usage bounds are respected.
* **Truncation**: dropping the last chunk removes the `final_flag` chunk — no authenticated final chunk exists → refuse. Dropping a middle chunk misaligns counters → tag failure. Reordering → tag failure. Empty file: `plaintext_len = 0`, encoded as a single final chunk over empty plaintext (a lone 16-byte tag) — uniform handling, no special case.
* **Chunk size**: fixed 1 MiB plaintext, matching `HASH_STREAM_BUFFER_SIZE` (`backup.rs:51`); the final chunk may be short. This is not padding and does not hide lengths: the plaintext frame header and ciphertext lengths reveal file/chunk layout (2.2).
* **Random access**: a chunk can be independently decrypted/verifiable from (DEK, frame_header, chunk_index), subject to correct manifest/frame mapping and approved GCM usage limits — restore streams sequentially, but a future inspector or R2b replay tooling can seek without reading the container.

### 3.4 On-disk layout of an encrypted copy

Extends the reader rule of `online-backup.md` 4.6 without changing the plaintext format:

```
<to>/<YYYYMMDD_HHMMSS>/
├── backup.meta.json          # PUBLIC header (3.4.1) — the 4.6 extension point, encryption ≠ "none"
└── payload/
    └── payload.bin           # frames (3.3) ‖ encrypted inner manifest (3.5)
```

The format stays an opaque encrypted container `payload/payload.bin` plus public header `backup.meta.json`; the v2-shaped manifest—including names, sizes, hashes and `format_epoch`—is encrypted. The copied `format.stamp` is included as an ordinary encrypted payload file, not omitted or exposed publicly. On restore, cross-check the decrypted stamp's epoch against the authenticated manifest epoch, then apply the same R1 restore stamp gate; missing/corrupt stamp handling is unchanged. The stamp remains an ordinary path/hash-bound manifest entry. This preserves R2a's decrypted manifest↔stamp cross-check rather than making the epoch a sole-manifest gate input.
* 3.4.1 `backup.meta.json` — the public header (exact field set; nothing else public):

```
{
  "scheme": "shamir-backup-crypt-v1",
  "format_version": 1,
  "created_at_unix_ns": ...,          // public metadata; owner approval pending (Q13)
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
`scheme ‖ format_version ‖ backup_id ‖ container.content_len ‖ created_at_unix_ns`
(E5) — the rotation-stable public-header fields ONLY. `key_id` and the KDF
block are deliberately excluded: `backup-key rewrap` (4.4) rewrites exactly
those two fields in `backup.meta.json` while the container stays
byte-identical, so an AAD that bound them would make every re-wrapped copy
refuse its own verification. `backup_id` is independently random per backup and not guaranteed unique; accidental collisions remain possible. The manifest key derives from the DEK and binds the id in its AAD; the wrap AEAD authenticates the wrapped DEK and wrap metadata. Cross-copy file/chunk mixing must fail the authenticated mapping or tags scoped to the DEKs and identifiers; the exact frame-to-manifest bijection and bounded codec checks remain OPEN under Q15.
| 

* File ORDER, per-file `plaintext_len` and the frame↔name↔hash mapping are committed: a frame moved to another position, a file substituted by another file's frames, or a manifest edited — all fail the record tag or the per-chunk tags.
* The R2a consistency point and stamp epoch are inside the same authenticated record: the header/manifest pair cannot be mixed and matched across copies.
* The plaintext SHA-256 per file (the v1 entry shape, `backup.rs:155-165`) is retained inside the manifest — after decryption, restore re-hashes the plaintext files it staged and re-checks them, so the decrypted output satisfies the SAME integrity property as a plaintext v1 snapshot (`verify_manifest` semantics applied post-decrypt), not just AEAD tags.
* Manifest size cap: the serialized manifest body MUST be capped at 16 MiB and the reader checks the declared/bounded length before allocating it (E12; writer refuses to produce a bigger body). This cap is a new supported-size restriction, not a claim that today's writer already had an equivalent bound: `write_manifest` collects all entries in RAM before serialization (`backup.rs:330-356`). Decoded JSON, indexes, path strings and per-entry/count overhead require separate bounds and add to memory beyond the serialized cap (3.6, Q9).
* **Q15 (OPEN codec contract, required before implementation).** Freeze an explicit terminal manifest record with magic plus bounded length/trailer; fixed-endian integer widths and exact AAD/HKDF encodings; checked offset arithmetic and chunk counts, including the empty-file encoding; and a bijection between manifest `file_id`/order/path/hash and each frame's salt, header digest, offset and length. Readers must enforce exact EOF and refuse extra/trailing bytes or unreferenced frames. Public JSON must be strict, canonical and bounded (reject duplicate fields, cap nesting depth and KDF parameters before invoking Argon2id). Do not treat any of these codec details as already decided or implemented. A complete older valid backup remains a rollback residual; mixing files or chunks from different copies fails the mapping and tags scoped to the DEK and identifiers.

### 3.6 Streaming shape and memory (P5)

Backup encrypt loop per file: read a 1 MiB source buffer → AEAD-seal → write ciphertext+tag. The public `aes256gcm_encrypt_with_cipher` wrapper returns a new `Vec` (`crypto.rs:405-421`) while the source buffer is still live; decrypt's owning wrapper likewise allocates a returned `Vec` (`crypto.rs:424-441`), while the in-place decrypt API is optional (`crypto.rs:456-468`). Budget for two chunk-sized buffers, tags, capped serialized manifest, and separately bounded parsed/index/path overhead—not a 17 MiB total-heap cap. Keys, subkeys, hex-decoded key bytes, raw plaintext buffers and returned plaintext `Vec`s must use explicit `Zeroizing`; do not promise that AES schedules or OS copies are wiped. Plaintext hashes are computed in the same source pass before sealing. Restore preflight authenticates and hashes the entire input, discards plaintext, and stages nothing. The staging pass then reauthenticates the header, manifest and every chunk before writing authenticated plaintext; it re-hashes output and cleans the stage without swap on mutation between passes. This detects path replacement, not mutation through the same open inode/handle unless the implementation also detects that case. Partial/cancelled output is not resumable; publish only a complete, authenticated container.

## 4. Keys

### 4.1 Providers

A small trait (PROPOSED, `shamir-sync`, §7 PR1): `async fn kek(&self, key_id_hint: Option<&str>) -> Result<Zeroizing<[u8;32]>, KeyProviderError>` plus `fn key_id(&self) -> Result<String, _>`.

| Provider | Config | Behaviour |
|---|---|---|
| **file** (DEFAULT) | `[backup] key_file = "<path>"` | Reads the 64-hex-char key file; refuses missing/unreadable/malformed. Created by `backup-key generate` (4.2). |
| **env** (opt-in) | `[backup] key_env = "VARNAME"` | Reads `std::env::var_os(VARNAME)`; hex-decodes 32 bytes; zeroizes the OS-string buffer after decode. Never from argv (process lists leak argv). Documented hazard: environment exposure to child processes and crash dumps; intended for CI/dev, not production defaults. |
| **hook** (typed, off by default) | `[backup] key_hook = "<registered name>"` | A compiled-in `trait BackupKeyProvider` registered by the EMBEDDING application (like `meta_port`-style ports, `server/shamir-sync/src/meta_port/`); resolves key id → KEK (unwrap-by-id). NO shell-out: an external KMS integration is the embedder's code, not a subprocess the database spawns. Disabled unless configured; no built-in providers. |
| passphrase | `[backup] passphrase_*` or `--key-passphrase` prompt | Optional convenience provider; KEK via Argon2id (3.1); header carries salt+params. Off by default (automation needs a stored secret either way — the release plan's own remark, `02-online-backup-and-encryption.md:115`). |

Default when NOTHING is configured: mode `off` behaves exactly as today (plaintext copy, v1/v2 manifest — 5.1).

### 4.2 Key generation and refusal

* `shamir-server backup-key generate --file <path>` (PROPOSED subcommand): 32 bytes from `try_random_bytes`, hex-encoded, written through the file-secrecy helper (4.5), never echoed to stdout beyond the path and key id; prints the key id for inventory.
* Refusal matrix: mode `required` + no provider configured → backup and restore refuse with a distinct error naming the mode (fail closed); mode `auto` + no provider → plaintext allowed (today's behaviour); explicit `--plaintext` override → only accepted in `auto`, refused in `required` (E7; release plan `02-online-backup-and-encryption.md:127-129`); a key file that fails `verify_private_file` (permissions, owner, symlink) refuses backup AND restore with a distinct error before any work (release plan `02-online-backup-and-encryption.md:139-142`).

### 4.3 Hygiene

* All key/DEK buffers are `Zeroizing`; provider errors and Debug outputs never contain key bytes — the redacted-Debug precedent of `TokenKey` (`server_meta.rs:186-190`) and `ServerSecrets` (`config.rs:37-44`).
* Logs, metrics and audit record the `key_id` ONLY (E9); the encryption module contains no `tracing` call that can receive key material (source-level test guard in the style of `shamir-lang`'s dependency scan, listed in §6).
* `constant_time_eq` (`crypto.rs:193-195`) for any key-id comparison during unwrap-by-id.

### 4.4 Rotation (re-wrap, E8)

* `backup-key rewrap --copy <snapshot_dir> --from-key <old> --to-key <new>`: unwraps the DEK with the old KEK (AEAD tag check), re-wraps under the new KEK with a fresh wrap nonce and new `key_id`, rewrites ONLY `backup.meta.json` (atomic write, same-dir tmp + rename + fsync — the `write_manifest` durability precedent, `07-operations.md:921-922`). The container, inner manifest and all ciphertext stay untouched. Rewrap keeps `backup_id`, `created_at` and `container.content_len`, the fields bound by the inner-manifest AAD; verify/restore with the new key must succeed, subject to Q14 caps and Q15's frozen codec contract.
* Properties: re-wrap changes zero payload bytes (testable byte-identity of `payload.bin` before/after); the old key, once compromised, decrypts every copy still wrapped under it — rotation is forward protection for NEW copies plus an operator-driven re-wrap campaign for existing ones; a re-wrap of a copy the attacker has already exfiltrated does not un-leak it (residual, stated in the guide).
* Server key rotation scheduling (when to rotate) is R2d territory — boundary note only.

### 4.5 Key-file permissions through `shamir-private-dir` (E13)

PROPOSED extension of `foundation/shamir-private-dir` (new functions beside the existing directory pair, `lib.rs:27-30`):

* `create_private_file(path)` — Unix: create with mode `0600` via `OpenOptionsExt::mode`, verify owner = euid and `mode & 0o077 == 0` (mirroring `unix.rs:30-46`'s checks for a file); Windows: `CreateFileW` with a `D:P(A;;FA;;;<sid>)` SECURITY_ATTRIBUTES from the existing `OwnerOnlySecurityDescriptor` pattern (`windows.rs:46-51,263-312`), verify by descriptor walk.
* `verify_private_file(path)` — same invariants at every read (the crate's own "verify at every open" doctrine, `lib.rs:8-11`).
* When a key file is configured in ANY non-`off` mode, the provider is constructed and `verify_private_file` runs at configuration validation — server boot and offline CLI start (`main.rs:304` discipline) — so a bad-permission key refuses EARLY, matching the release plan's hygiene bullet (`02-online-backup-and-encryption.md:139-142`: at startup the server checks the rights and refuses a key accessible to others); the per-read verification stays as defense in depth.
* Scope note: the current Unix verify checks the FINAL component only (`unix.rs:30-46`); parent-directory traversal hardening stays the operator's documented duty (`data-protection.md` 1.5, `:105-129`) — unchanged by this design.
* The direct workspace edge `shamir-sync → shamir-private-dir` is new: `shamir-sync` has no current direct dependency on it (`server/shamir-sync/Cargo.toml:13-52`), and `shamir-server` also lacks a current direct edge, so it is not an existing-edge alternative. If helpers live in `shamir-private-dir`, the new edge requires owner approval (Q1). Hosting helpers in `shamir-server` would instead require a new edge there. This adds no lockfile package because the crate is already a workspace member.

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
* `auto` + key configured: EVERY copy (offline CLI and, once R2a lands, the online admin operation — the server-side op reads the same config block) is encrypted; a plaintext copy requires the explicit `--plaintext` command flag (release plan `02-online-backup-and-encryption.md:127-128`).
* `required`: plaintext copies refuse outright (`--plaintext` included); a missing/unreadable key refuses the backup AND is a boot-time configuration validation error surfaced early (config `validate()` extension, `main.rs:304`).
* Exactly one key source may be configured — `key_file` xor `key_env` xor `key_hook` xor passphrase; two or more is a configuration validation error (never an unspecified precedence).

The offline CLI already loads the config for every subcommand (`main.rs:303-304`), so `backup --to` picks the block up with no new plumbing; `restore --from` likewise resolves its key provider from config, with a `--key-file` CLI override for off-host recovery (§7 guide flow).

### 5.2 Restore detection and dispatch (E10)

`restore --from <dir>` inspects the snapshot root:

| Snapshot shape | Behaviour |
|---|---|
| `manifest.json` present AND `backup.meta.json` absent (or its header says `encryption: "none"` — R2a's plaintext copies carry that header, `online-backup.md` 4.6) | legacy/plaintext path — exactly today's sequence: `verify_manifest` (`restore.rs:174`) → stamp gate (`:180`) → stage (`:183-214`) → swap (`:251-321`); encryption adds nothing to this branch — after R2a lands it also carries R2a's replay for `kind = "online"` copies (`online-backup.md` 5). |
| `backup.meta.json` present with `scheme = "shamir-backup-crypt-v1"` (and no `manifest.json`) | encrypted path: resolve provider → unwrap DEK (P3 checkpoint BEFORE staging) → keyless structural check (sizes) → authenticated full check (container tags + inner manifest) → THEN stage: stream-decrypt frames into the atomically-created stage dir (`restore.rs:203` analogue) → re-hash staged plaintext against the inner manifest (3.5) → stamp gate on the DECRYPTED epoch → ticket invalidation + marker + swap, all as today from `restore.rs:226` onward. |
| `backup.meta.json` unreadable, unknown `scheme`/`format_version`, or an encrypted-scheme header alongside `manifest.json` | refuse (ambiguous or foreign copy — never adopt) |
| neither file | refuse (today's `ManifestMissing` analogue; never adopt an unknown directory) |

The dispatch branches on the header CONTENT (scheme), never on the file's mere presence — R2a's plaintext snapshots also carry `backup.meta.json` (4.6), so presence alone must not select the encrypted path. Restore of an encrypted copy requires a resolvable key provider in EVERY mode; under `off` with no key and no `--key-file` it refuses with a distinct error before staging (P3/P6 semantics hold in every mode). Restoring a legacy PLAINTEXT copy stays allowed in every mode including `required` — `required` governs the creation of copies, and blocking recovery of an old plaintext copy would be an availability hazard (owner option to tighten, 9/Q12).

Old-binary behaviour on an encrypted copy: an older binary sees no `manifest.json` → its `verify_manifest` fails `ManifestMissing` (`backup.rs:87,413-415`) → refuse, nothing written. Fail-closed by the existing code, no special case needed.

### 5.3 Verify of an encrypted copy (E11)

New offline `verify` subcommand (the first CLI for verify — today it is library-only, §1.1):

* WITHOUT a key: parse `backup.meta.json`, check the scheme/version fields, check `payload.bin` exists with exactly `content_len` bytes, check frame-header structure walks to the declared end. Detects truncation, deletion, gross corruption. CANNOT detect tampering — stated honestly; the guide says so next to the command.
* WITH `--key-file` (or config provider): additionally authenticate every chunk tag, the frame headers, the inner manifest record, re-check the manifest's internal binding (3.5), and re-derive per-file plaintext SHA-256 by decrypting (streaming, P5 memory). This is the release-plan acceptance "Повреждение любого байта копии обнаруживается проверкой" (`02-online-backup-and-encryption.md:165`) — satisfied by verify-with-key, which is also the guide's recommended scheduled check (§7).
* Plaintext copies: verify runs the existing `verify_manifest` (`backup.rs:411`) unchanged.

## 6. Tests and acceptance (CI only)

All tests run in the PR's CI (`./scripts/test.sh` scopes `@server`, `@storage`, `@e2e`; full tier = Ubuntu/Windows/macOS — the weekly schedule already covers `shamir-server` + `shamir-e2e` on all three OS). Nothing runs locally (CLAUDE.md policy). Per-crate placement: container/codec/crypto units in `shamir-sync` (`src/sync/durability/backup/crypt/tests/` per the tests-directory convention); CLI wiring in `shamir-server`; end-to-end backup→transport→restore→boot in `shamir-e2e` once the online path lands (offline e2e possible immediately).

| # | Test | Property | Crate |
|---|---|---|---|
| 6.1 | Round trip: small fixture backup with key → verify-with-key → restore → boot → content equality | P1, E2 | shamir-e2e |
| 6.2 | Tamper matrix: flip 1 byte in (a) header JSON, (b) wrapped DEK, (c) chunk i of file k, (d) the final chunk, (e) frame header, (f) inner manifest; plus truncate container, append trailing junk, delete a chunk, duplicate a chunk, reorder two frames, add an extra payload file. Each: restore AND verify-with-key refuse; keyless verify additionally refuses truncation and growth against `content_len` (5.3); `data_dir` and stage dir untouched | P2 | shamir-sync (unit) + shamir-e2e (restore) |
| 6.3 | Wrong key: well-formed but different key file → refuse before stage-dir creation (assert sibling absent) | P3 | shamir-sync + shamir-server |
| 6.4 | Missing key under `required` (backup and restore refuse); `--plaintext` under `required` refused; `--plaintext` under `auto` allowed; `off` unchanged vs today's snapshot format (v1 byte-compat) | E7 | shamir-server |
| 6.5 | Rotation: create copy under K1 → `rewrap` to K2 → byte-identity of `payload.bin` preserved → verify+restore with K2 green, with K1 refused (after rewrap) | E8 | shamir-sync |
| 6.6 | Large stream: 256 MiB synthetic single file through backup+restore completes; peak payload-path allocation stays ≤ chunk buffer + manifest cap (allocation hook) | P5 | shamir-sync |
| 6.7 | Empty file, file of exactly chunk_size, file of chunk_size+1 (frame edge cases); 0-file and single-file manifests | 3.3 | shamir-sync |
| 6.8 | Paired throughput: 64 MiB fixture copied plaintext vs encrypted on the same runner in one test; assert encrypted wall ≤ 2× plaintext (PROPOSED budget, calibrated once, pinned) | P7 | shamir-server integration |
| 6.9 | Three OS: the §6 suites run in the full-tier matrix (Windows path/secrecy-ACL code paths, Unix mode bits, macOS parity) | all | CI matrix |
| 6.10 | Hygiene guard: module-boundary source scan (shamir-lang dependency-guard style) asserts the encryption module contains no `tracing`/`log`/`println`/stdout references at all — no output channel it could leak through; plus unit tests asserting every key type's Debug is redacted | E9 | shamir-sync |
| 6.11 | Old binary on encrypted copy: simulate by pointing legacy `verify_manifest` (`backup.rs:411`) at an encrypted fixture → `ManifestMissing` refusal | E10 | shamir-sync |
| 6.12 | Key freshness: the same file encrypted in two write attempts (or two backups) yields different salts and different ciphertext; two concurrent encrypted backups to different destinations both succeed with independent DEKs/backup_ids | E3 | shamir-sync |

## 7. Implementation plan (≤ 3 PR-sized steps)

1. **Format + keys library** (`shamir-sync`, `shamir-private-dir`): the container codec (frames/chunks/nonces/AAD, 3.3), header + inner-manifest encode/decode with preserved-unknown keys (3.4, 3.5), key-provider trait + file/env providers (4.1), the `shamir-private-dir` file-secrecy functions (4.5), units 6.2/6.5-6.7/6.10. NO CLI, NO config, NO behaviour change of `backup()`/`restore()`. Costs declared to rust-guard: new files under the durability tree (folder budget per `online-backup.md` 4.1's regroup — the online module's `backup/` folder is the natural home for `crypt/`; if R2a has not landed, the same regroup is executed by THIS PR first; counts verified by listing, this review: `src/` 7, `sync/` 7, `durability/` 7 entries — the regroup leaves `durability/` at 6 and `backup/` at 4 once `crypt/` joins; `crypt/` itself must stay <= 7 entries: mod, container, header, manifest record, provider, error, tests/), the new workspace edge `shamir-sync → shamir-private-dir`, and reuse of `shamir_connect::common::crypto` (existing edge, `Cargo.toml:15`).
2. **Wiring: config + offline CLI + rotation + verify** (`shamir-server`): `[backup]` config block with `off/auto/required` (5.1), `--plaintext` override, encrypted branch of `backup` and `restore` (5.2 dispatch, P3 checkpoint), new `verify` and `backup-key generate`/`rewrap` subcommands (5.3, 4.2, 4.4), tests 6.3/6.4/6.8, and the operations-guide section (below). Server boots refuse `required`-without-key early (`main.rs:304`).
3. **Online integration + e2e** (`shamir-sync` online module, `shamir-server`, `shamir-e2e`): hook the encryption stage into the R2a copy engine (encrypt-on-write in steps C/D/E of `online-backup.md` 4.2, fresh salts per re-copy pass — E3 is what makes this safe), `backup.meta.json` in the online snapshot layout per 4.6's reader rule, end-to-end tests 6.1/6.2-restore/6.9 on the three OS, and the release-gate check from `README.md:102-103`. Ordering note: if R2a lands first, PR3 is pure integration; if R2c lands first, PR1/PR2 stand alone on the offline path and PR3 activates the online path. The plan's own order is R2a first (wave 2, `README.md:83`) before R2c (wave 3, `README.md:84-85`), matching the dependency row (`README.md:63`); PR1/PR2 can still stand alone because the inner-manifest shape they encrypt is defined by the accepted `online-backup.md` 4.5, not by R2a code — landing R2c before R2a is a sequencing deviation to note for the owner, not a dependency violation.

**Operations guide** — extend `docs/guide-docs/guide/07-operations.md` `## 8. Backup` (`07-operations.md:856`) with a `### Backup encryption (R2c)` subsection: generating and storing the operator key (`backup-key generate`, file permissions via private-dir, 0600/one-ACE), the three modes and their config lines, what the public header reveals (2.2) and what it hides, `verify` with and without a key and WHY keyless verify is not tamper detection (5.3), restore flow incl. `--key-file` on a clean machine, rotation procedure and its limits (4.4), key-loss = copy-loss (P6) and the "test your key" routine, the old-binary fail-closed note (5.2), and the R2b/R2d boundary sentences. (Same guide file the release gate names at `README.md:107-108`.)

## 8. Boundaries with the other directions

1. **R2a (online backup)** — accepted design, unchanged. This design consumes exactly its 4.6 extension point (`online-backup.md:226-236`) and adds one constraint R2a's copy engine must honor: encrypt-on-write with a fresh frame salt per (re)write attempt (E3) and no plaintext spill to the destination (P4). R2a's `backup.meta.json` placeholder value `encryption: "none"` becomes the header document of 3.4.1 on encrypted copies; on plaintext copies R2a's v2 manifest stays exactly as R2a defined it.
2. **R2b (point-in-time)** — the container's per-chunk random access (3.3) and the inner manifest's per-repo consistency positions (3.5) are the anchors R2b replay tooling needs; no R2b design is attempted here. Boundary: R2b reads encrypted containers through the same decrypt API; it never gets a keyless plaintext view.
3. **R2a secret-exclusion requirement** (`02-online-backup-and-encryption.md:74-76` — server secrets excluded from copies by default, inclusion only into encrypted copies) is an R2a copy-scope decision; R2c supplies the precondition (an encrypted copy exists) and otherwise changes nothing about what is copied.
4. **R2d (schedule/retention)** — key-rotation SCHEDULING and prune of re-wrapped vs original copies are R2d policy; the re-wrap TOOL of 4.4 is R2c.

## 9. Open questions (each with a default)

* **Q1. New direct workspace edge `shamir-sync → shamir-private-dir`** (4.5). Default: accept (internal foundation crate, no new lockfile package, no new external dependency); alternative — host the key-file helpers in `shamir-server` with the same edge there.
* **Q2. Recipient public-key mode** (`02-online-backup-and-encryption.md:116` — server encrypts only, private key off-host; needs a KEM/HPKE-style dependency NOT in the graph). Default: NOT in R2c; file mode ships; revisit as the follow-up owner decision the release plan already anticipates (`README.md:118-121`).
* **Q3. Compression before encryption** (`02-online-backup-and-encryption.md:143`). Default: none in R2c — a compressor is a new dependency and grows the attack surface (post-decompression parsing) for a format whose payload is mostly already-LZ4-compressed fjall pages (`data-protection.md:29`).
* **Q4. AEAD alternative XChaCha20-Poly1305** (192-bit random nonces, no counters). Default: AES-256-GCM per E1 (zero new packages); XChaCha noted as the owner-decision alternative if the counter construction is ever judged too delicate — it would add the `chacha20poly1305` + `poly1305` packages (both absent from `Cargo.lock`; the underlying `chacha20 0.10.2` cipher crate IS present as `rand 0.10.3`'s RNG core, `Cargo.lock:619`), per the release-plan dependency rule.
* **Q5. Passphrase provider in the first PR** (4.1). Default: trait + file/env/hook ship; passphrase provider ships with PR2 only if the owner wants it — the automation story (the actual requirement) always needs a stored secret, so file mode is the operative default.
* **Q6. Config schema migration friction** (`config.rs:103-104` strict schema: old binaries refuse a config carrying `[backup]`). Default: accept and document the upgrade order (roll binaries before adding the block); alternative — a sidecar config file for backup settings (rejected as a second config surface).
* **Q7. Rotation tool surface** (4.4). Default: offline CLI `backup-key rewrap` per copy dir; alternative — a multi-key ring on restore (restore tries configured key ids) so copies re-wrap lazily; deferred until an owner asks for it.
* **Q8. Encrypted copies and the v2 plaintext manifest** (3.4 — no `manifest.json` on encrypted copies, deviation from the loose 4.6 reading). Default: as E2 (release-plan mandated); if the owner prefers a visible EMPTY marker `manifest.json` for tooling that expects one, it would carry only `{ "format_version": 2, "encryption": "external" }` — cosmetic, needs no format change.
* **Q9. Inner-manifest size cap** (3.5, E12). Default: 16 MiB body cap — about 45k manifest entries at typical sizes (path + 64-hex hash + JSON overhead is roughly 350 B/entry, so 100k long-path entries would NOT fit); a large fjall directory (tens of thousands of LSM segment files) can approach the cap, and the writer enforces it WHILE ACCUMULATING entries (fails fast at collect time, not after the copy), the error naming the cap; revisit only if a deployment ever hits it.
* **Q10. Throughput budget** (P7). Default: encrypted ≤ 2× plaintext wall time on the same CI runner for the 64 MiB paired fixture; calibrate once in CI when 6.8 first runs and pin the measured factor. The paired test prints both measurements on failure, and the pinned factor changes only by an explicit re-calibration change — CI noise cannot silently move the budget.
* **Q12. Restore of a legacy plaintext copy under mode `required`** (5.2). Default: allowed — `required` governs copy CREATION; refusing plaintext restore would block recovery from pre-encryption copies. Alternative: refuse without an explicit `--allow-plaintext-restore` override.

* **Q14 (OPEN GCM usage limits, required before implementation).** Security sign-off must set numeric per-file and per-KEK limits for GCM blocks/invocations and failed authentication attempts, including aggregate use across concurrent processes and rewraps. Implementations must enforce approved limits and fail closed at them; no cap is specified or claimed safe here. The random salt collision estimate in E3/3.3 is not a GCM security proof.
* **Q15 (OPEN codec contract, required before implementation).** Freeze an explicit terminal manifest record with magic plus bounded length/trailer; fixed-endian integer widths and exact AAD/HKDF encodings; checked offset arithmetic and chunk counts, including the empty-file encoding; and a bijection between manifest `file_id`/order/path/hash and each frame's salt, header digest, offset and length. Readers must enforce exact EOF and refuse extra/trailing bytes or unreferenced frames. Public JSON must be strict, canonical and bounded (reject duplicate fields, cap nesting depth and KDF parameters before invoking Argon2id). Do not treat any of these codec details as already decided or implemented. A complete older valid backup remains a rollback residual; mixing files or chunks from different copies fails the mapping and tags scoped to the DEK and identifiers.




1. `online-backup.md` 4.6 sketches `backup.meta.json = { encryption: "none", engine: "copy+wal-replay" }` (`online-backup.md:233`) — this design keeps that exact file name and reader rule, extends the object per 3.4.1, and (per E2/Q8) removes the visible manifest AND the copied `format.stamp` from encrypted copies, neither of which 4.6's prose anticipated; the release plan's names-and-hashes-inside rule (`02-online-backup-and-encryption.md:105-106`) decides the conflict.
2. `docs/guide-docs/guide/07-operations.md:885` cites `crates/server/shamir-server/src/backup.rs` as the module doc carrying the "Future enhancement (P2)" comment — no such file exists; the module is `server/shamir-sync/src/sync/durability/backup.rs` (re-exported at `server/shamir-server/src/lib.rs:30` and dispatched at `main.rs:371-372`). The same stale path appears a second time at `07-operations.md:154` (`crates/server/shamir-server/src/backup.rs:3-32`). Stale guide citations, listed here, not edited by this document.
3. The release plan's R2c dependency row says R2c depends on "R2a (формат копии)" (`README.md:63`) — confirmed by 8.1: the encrypted layout is defined against the 4.6 reader rule, and PR3 (§7) is the only online-dependent step; PR1/PR2 stand alone on the offline path.
4. `data-protection.md` 1.1 documents the delegated at-rest model and even pre-registers this design's premise ("Backups / snapshots / replicas — same requirement", `data-protection.md:84`) — R2c moves backups from "operator must encrypt the volume" to "the database encrypts the copy", which is exactly the README principle-3 split (`README.md:43-48`); no contradiction, the scopes are disjoint (data dir vs. leaving-the-machine).

## Review

Independent review of this document (brief
`docs/dev-artifacts/prompts/release/21-r2c-backup-encryption-design-review.md`). Every
OBSERVED claim was re-opened against the code, the lockfile and the manifests; the
scheme was attacked along every path the brief names. Severity: blocker / major /
minor / note. All line references below were re-verified in this worktree.

1. **Major — plaintext frame headers contradict the leak claims (2.2, P1, summary).**
   What was wrong: 3.3 places `frame_header` (magic, frame_version, file_id, salt,
   `plaintext_len`, `chunk_size`) in the container as plaintext — necessarily, since the
   keyless walk (5.3) and subkey derivation before decryption read it — yet 2.2 claimed
   the file count and per-file sizes are recoverable "only AFTER decryption, never from
   public bytes", and P1 listed the file count inside the indistinguishable set, while
   the summary admitted "file sizes" leak: three mutually inconsistent statements.
   Evidence: this document 3.3 vs 2.2 vs 0. The release-plan minimum (names + manifest +
   hashes inside the ciphertext, `02-online-backup-and-encryption.md:105-106`) is still
   met. Changed: summary leak clause, 2.2 rewritten to the true public set (header +
   frame count, per-file `plaintext_len`, salts, `file_id`, chunk layout), P1 corrected,
   P8b wording. Decision kept: the frame header stays as specified (moving
   `plaintext_len` out would break the keyless walk); the leak is now stated, not
   misdescribed.
2. **Major — restore dispatch keyed on file presence breaks on R2a plaintext copies
   (5.2 vs `online-backup.md` 4.6).** What was wrong: the dispatch table routed any
   snapshot with a `backup.meta.json` into the encrypted path, but `online-backup.md`
   4.6 (`online-backup.md:226-236`, the header at `:233`) gives EVERY online snapshot —
   plaintext included — a `backup.meta.json` with `encryption: "none"`; a plaintext
   online copy would have been "decrypted". Changed: 5.2 branches on the header CONTENT
   (`scheme = "shamir-backup-crypt-v1"`), refuses ambiguous shapes (encrypted-scheme
   header alongside `manifest.json`, unknown scheme), and states the `encryption:
   "none"` compatibility rule. This is the design-side fix; `online-backup.md` untouched.
3. **Major — thirteen release-plan citations pointed at wrong lines.** The owner
   decision of 2026-11-11 sits at `02-online-backup-and-encryption.md:88-90` (was cited
   `:81-84`); names-and-hashes `:105-106` (was `:98-99`); header-fields `:107-108` (was
   `:100-102`); server-compromise-reveals-key `:114` (was `:107`); "Пароль" row `:115`
   (was `:108`); automatic-mode bullets `:127-129` (was `:120-122` / `:120-121`);
   compression `:143` (was `:136-137`); acceptance section `:161-172` (was `:154-165`);
   tamper acceptance `:165` (was `:158`); secret exclusion `:74-76` (was `:67-69`);
   recipient-key row `:116` (was `:109-116`). Changed: all corrected in place.
4. **Major — wrap-nonce budget under the long-lived KEK was unstated (3.1/3.2).** What
   was wrong: the design's own standard ("the one GCM hazard a chunked streaming design
   must actively prevent") was applied to chunk nonces but not to `nonce_wrap`, which is
   12 RANDOM bytes under a KEK reused across many backups; the random-nonce collision
   bound (~n^2/2^96) deserves an explicit budget like any other GCM limit. Practically
   unreachable (2^32 wraps per key at the 2^-32 level), and 4.4's rewrap campaign is the
   retirement point. Changed: budget sentence added to 3.2. Decision kept: random wrap
   nonce (a wrap counter would be header state shared across copies for no practical
   gain).
5. **Major — the release plan's startup key-permission check was not covered
   (`02-online-backup-and-encryption.md:139-142`).** What was wrong: 4.5 verified the
   key file "at every read", but nothing said WHEN the first read happens; the release
   plan requires the server to check the key's permissions at startup and refuse a key
   accessible to others. Boot-time validation existed only for `required`-without-key.
   Changed: 4.5 gains the provider-construction-at-configuration-validation rule (any
   non-`off` mode, server boot and CLI start), per-read verification stays as defense in
   depth; 4.2's refusal matrix gained the bad-key-file row.
6. **Minor — restore of an encrypted copy with no key configured (mode `off`) and
   plaintext restore under `required` were both unstated (5.2).** Changed: 5.2 now
   states the encrypted restore needs a resolvable provider in every mode (distinct
   refusal before staging, P3/P6) and that legacy plaintext restore stays allowed under
   `required` (recovery must not be bricked); the tighten-it option is open question
   Q12 with the allow default.
7. **Minor — multiple key sources were unspecified (4.1/5.1).** Two configured sources
   (`key_file` + `key_env`, say) had no defined behaviour. Changed: exactly-one-source
   rule added to 5.1; ambiguity is a configuration validation error.
8. **Minor — E3 overstated "structurally impossible"; the concurrency cases the brief
   names were not written down.** Salts are CSPRNG-random, not counters: reuse across
   attempts is probabilistic at ~2^-128, not impossible. Changed: 3.3 and the E3 row
   corrected to the honest bound plus the CSPRNG requirement, and the independence
   sentence added covering two backups at once, two binaries, the seal-barrier re-copy,
   and the fresh-run-after-cancel path. New test 6.12 pins the freshness property.
9. **Minor — inner-manifest AAD encoding was unpinned (3.5).** "A canonical byte
   string" without a fixed encoding invites implementation drift between writer and
   reader. Changed: fixed length-prefixed field encoding, integers little-endian at
   fixed width, same discipline for the wrap and chunk AADs, pinned by the codec tests.
   No scheme change.
10. **Minor — Q9's arithmetic was wrong.** "≥ 100k files with long paths" does not fit
    16 MiB (~350 B/entry gives ~45k); a large fjall directory can genuinely approach
    the cap, and nothing said WHEN the cap is enforced (after the copy would waste a
    whole backup). Changed: Q9 states the real entry budget and collect-time enforcement;
    the 16 MiB decision itself is kept.
11. **Minor — citation corrections in 1.4.** `try_random_bytes` is `crypto.rs:104-119`
    (not "62-80 area"); the legacy panicking wrapper is `:62-73`. `KdfParams` is defined
    at `common/primitives/kdf_params.rs:11` (crypto.rs:13 is only the import). The sha2
    usage line is `backup.rs:40,61` (`:21` is module-doc prose). Changed.
12. **Minor — test-plan corrections.** 6.10 as written ("no call site can receive
    key-typed values") is not implementable as a source scan; changed to the
    implementable form — the encryption module has no `tracing`/`log`/`println`/stdout
    references at module boundary (shamir-lang dependency-guard style) plus redacted-
    Debug unit tests. 6.2 gained the keyless truncation/growth refusals. Q10 gained the
    flake policy: both measurements printed on failure, re-calibration only by explicit
    change. The 2× budget itself is kept.
13. **Minor — implementation-plan corrections.** The wave-ordering sentence claimed
    "README.md:84-85 puts R2c in wave 3 beside R2a" — R2a is wave 2 (`README.md:83`),
    R2c wave 3 (`README.md:84-85`), and the dependency row (`README.md:63`) puts R2a
    first; rewritten, with the reason PR1/PR2 can still stand alone (the inner-manifest
    shape comes from the accepted `online-backup.md` 4.5, not from R2a code). Step 1's
    folder-budget note now cites counts verified by listing rather than by another
    document: `src/` 7, `sync/` 7, `durability/` 7 entries (regroup leaves
    `durability/` at 6, `backup/` at 4), `crypt/` bounded to 7 entries.
14. **Note — Q4 clarification (decision unchanged).** `chacha20poly1305` remains absent
    from `Cargo.lock`, but the underlying `chacha20 0.10.2` cipher crate IS present as
    `rand 0.10.3`'s RNG core (`Cargo.lock:619`), so the XChaCha alternative would add
    `chacha20poly1305` + `poly1305` only. The "no new packages" default for AES-256-GCM
    is unaffected.
15. **Note — second stale guide citation.** "Findings against other designs" item 2
    listed `07-operations.md:885`; the same stale
    `crates/server/shamir-server/src/backup.rs` path also appears at
    `07-operations.md:154`. Listed, not edited.
16. **Note — verified OK (no change).** All `backup.rs` citations (entry `:218`, copy
    `:591/:603-604/:625-628/:632-634/:652`, hash `:48-58`, manifest `:155-176/:330-345`,
    verify `:411-513`, `ManifestMissing` `:87/:413-415`); all `restore.rs` citations
    (`:158/:167-170/:174/:180/:183-214/:203/:217-224/:234/:248/:331-332/:251-321`);
    `main.rs` (`:137-167/:303-304/:327-329/:372/:383`; dispatch `:329-420` has no
    verify); `Cargo.lock` versions (`aes-gcm 0.11.1` `:51`, `argon2 0.5.3` `:207`,
    `hkdf 0.13.0` `:1666`, `hmac 0.13.0` `:1675`, `sha2 0.10.9/0.11.1` `:3388/:3399`,
    `getrandom` x3 `:1535-1560`, `rand` x3 `:2784-2805`, `zeroize 1.8.2` `:5823`,
    `ring 0.17.14` `:2997`, `blake3 1.8.5` `:459`); manifests
    (`net/shamir-connect/Cargo.toml:24-32`, `server/shamir-sync/Cargo.toml:13-52` — no
    aes-gcm/hkdf/rand, `shamir-private-dir` absent, present in the lock at `:3823`);
    `crypto.rs` wrappers (`:104-119/:193-195/:202-207/:227-242/:352-392/:401-441/:456-471`)
    and module exposure (`lib.rs:23`, `common/mod.rs:17`, `primitives/mod.rs:3`);
    `server_meta.rs` (`:176-190/:197-245/:248-263/:440-453`); `ServerSecrets`
    (`server/infra/config.rs:26-44`); `boot/config.rs:103-104/:129`;
    `shamir-private-dir` (`lib.rs:27-30`, `unix.rs:12-46`, `windows.rs:46-48/:61-77/:104-255/:263+`);
    guide (`07-operations.md:856-937`, TLS PEM `:869-870`, `:885`, `:921-922`);
    `data-protection.md:29/:84/:89-103/:105-129`; `format-stamp.md` 3.5 (`:290`);
    `engine-metrics.md:29/:160/:317`; `online-backup.md` 4.5 (`:204-224`) and 4.6
    (`:226-236`, `:233`); `README.md:43-51/:63/:83-85/:102-103/:107-108/:118-121`. The
    GCM arithmetic of 3.2 (1 MiB chunk ≪ the 2^39−256-bit per-nonce bound; fresh subkey
    per file), the wrap-AAD/container decoupling (its rewrap consequence was missed here
    and corrected in finding 17), the per-chunk counter+final-flag domain separation, and
    the empty-file single-tag frame all check out as specified.

17. **Major — the inner manifest's AAD bound rotation-mutable header fields, making 4.4's
    rewrap self-contradictory.** What was wrong: 3.5 (and the E5 row) sealed the
    inner-manifest record under an AAD binding `key_id` and the KDF block — exactly the
    two header fields `backup-key rewrap` (4.4) rewrites — plus a "format epoch" that is
    not a public-header field at all (3.4.1 has no such field; the epoch travels inside
    the ciphertext, 3.4). A rewrap writes the new `key_id` into `backup.meta.json` while
    the container stays byte-identical, so the recomputed AAD no longer matches the
    sealed record: verify-with-key and restore refuse, 4.4's "a copy re-wrapped under the
    new key verifies and restores with the new key alone" and test 6.5's "K2 green" were
    impossible as specified. Evidence: this document 3.5 + E5 vs 4.4 vs 6.5 vs 3.4.1.
    Changed: the AAD now binds the rotation-stable public-header fields only
    (`scheme ‖ format_version ‖ backup_id ‖ container.content_len ‖ created_at_unix_ns`)
    with the full security argument in 3.5 (header↔container mixing is already excluded
    by `backup_id` — unique per backup, the manifest subkey's salt, bound by both AADs;
    `key_id`/`kdf_params` are authenticated by the wrap AEAD, which rewrap rewrites
    wholesale); E5 updated; 4.4 states the kept-field invariant explicitly. No scheme
    change; rewrap is now true as written.
18. **Minor — three citations of finding 3's own list were left uncorrected.** The body
    still carried the pre-correction numbers in 3.4
    (`02-online-backup-and-encryption.md:98-99`), the 4.1 passphrase row (`:108`) and
    "Findings against other designs" item 1 (`:98-99`); the correct targets are
    `:105-106` (names-and-hashes-inside) and `:115` (the "Пароль" row), re-verified
    against the plan file in this worktree. Changed: all three corrected.
19. **Minor — P8b misattributed the metadata-leak acceptance to the release plan.** The
    plan's open-header list (`02-online-backup-and-encryption.md:107-108`) names only the
    cryptographic header fields (format version, key id, KDF params, wrapped DEK); it
    does not list sizes, counts or timestamps, and the plaintext frame headers (2.2) add
    exactly those leaks beyond that list. Changed: P8b states honestly that the plan's
    list is met in the sense that no public byte is needed to decrypt, that the metadata
    leak is this design's stated residual, and that timestamps are already public via the
    copy's timestamped directory name (1.1, `online-backup.md` 4.6). The leak set itself
    is unchanged (finding 1's decision kept).
20. **Note — chunk-AAD index width inconsistent with the nonce counter.** 3.3's chunk AAD
    encoded `u32 chunk_index` while the nonce counter is u64 and `plaintext_len` is u64;
    a silent u32 wrap at 2^32 chunks (~4 PiB per file at 1 MiB chunks) is unreachable in
    practice but is exactly the writer/reader drift the AAD pinning (finding 9) exists to
    prevent. Changed: the AAD index widened to u64, matching the nonce counter; the
    encoding stays pinned by the codec tests.
21. **Minor — one citation in 1.1 misattributed the manifest file sync (corrects one
    entry of finding 16's verified-OK list).** "file synced (`backup.rs:343-345` per the
    F-19 doc `:201-217`)": `:343-345` is the encode step; the
    `File::create`/`write_all`/`sync_all` are `backup.rs:354-356` under the F-12 doc
    `:346-352`; F-19 (`:201-217`, call `:250`) is the separate destination-DIRECTORY
    fsync. Changed: the citation in 1.1.
22. **Note — two consistency tightenings with `online-backup.md` (no decision change).**
    (a) The 3.4 omission list covered `manifest.json` but the deviation from 4.6's layout
    sketch also includes the copied `format.stamp` (4.6's sketch shows it present);
    stated explicitly in 3.4 and in "Findings against other designs" item 1, with the
    consequence that R2a's plaintext manifest↔stamp cross-check (`online-backup.md` 5,
    "Stamp refusal") has no analogue on encrypted copies — the decrypted-epoch gate (5.2)
    is the sole stamp input. (b) 5.2's plaintext row froze "exactly today's sequence ...
    Unchanged", which after R2a lands must include R2a's replay for `kind = "online"`
    copies; the row now defers the branch's internals to R2a. All `path:line` evidence in
    findings 17-22 re-verified in this worktree.

**Verdict.** The scheme — envelope encryption, per-file HKDF subkeys with per-attempt
salts, counter+final-flag chunk nonces, authenticated inner manifest binding the
rotation-stable header fields, rewrap-only rotation, fail-closed restore/verify — is
sound and kept. The review's material corrections are the honest public-leak set
(finding 1), the content-based restore dispatch (finding 2), the explicit wrap-nonce
budget (finding 4), the startup key-permission rule (finding 5) and the inner-manifest
AAD restricted to rotation-stable fields so that rewrap is actually sound (finding
17); everything else is citation and wording repair. No home-made primitive is
proposed anywhere; every construction uses the existing `shamir-connect` wrappers.
Owner-level items left open: Q12 (new, plaintext restore under `required`), plus
Q1-Q11 as they stood.
