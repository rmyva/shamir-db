# Brief: design of automatic encryption of backups (release-1 R2c, design only)

## Why

A backup that leaves the machine unencrypted leaks the whole database. Direction R2c of the release plan is a release
blocker (`docs/dev-artifacts/release-1/README.md`; detail in `02-online-backup-and-encryption.md`, section 3: threat model,
scheme, where the operator key comes from, what "automatic" means, rotation and hygiene, and section 6 acceptance). The
online backup is designed in `docs/dev-artifacts/design/online-backup.md` (the owner accepted it on 2026-11-16: a physical
copy under two short write barriers plus WAL replay on restore); its section 4.6 leaves the extension point this design
fills. The offline `backup`/`restore` live in `crates/server/shamir-sync/src/sync/durability/`. This task produces the
DESIGN only.

## What

Write `docs/dev-artifacts/design/backup-encryption.md` (English, the style of `format-stamp.md`: numbered sections, a file
and line reference for every claim about the current code, OBSERVED and PROPOSED kept apart). It must:

1. **Map what exists (OBSERVED):** the backup and restore code paths, the manifest (v1 today and the v2 of
   `online-backup.md` 4.5), the layout of a copy, the cryptographic primitives already in the dependency graph (hashing,
   AEAD, key derivation: name the crates and versions from `Cargo.lock`) and the existing key and secret handling (token
   keys, the server security crate, configuration of secrets, the private-directory crate).
2. **Threat model and requirements as testable properties:** what an attacker with the backup files only learns (nothing
   but sizes and the stated public header fields), tamper detection of every file and of the manifest (any change refuses
   restore), key loss behaviour, no plaintext of a database file ever written to the destination, bounded memory on large
   files, and the cost (throughput) on the CI runners.
3. **Specify the scheme:** envelope encryption (a per-backup data key wrapped by the operator key), the AEAD and its nonce
   discipline per file and per chunk, chunking for streaming and random access during restore, authenticated header and
   manifest binding (file order, sizes, the consistency point), and the on-disk layout as an extension of `online-backup.md`
   4.6 without a format change of the unencrypted copy. Prefer primitives already in the dependency graph; a new dependency is
   an owner decision with the alternative that needs none.
4. **Keys:** where the operator key comes from (`02-online-backup-and-encryption.md` "Откуда берётся ключ оператора"):
   file, environment, an external key-management hook; the default; refusal when no key is configured and encryption is
   required; rotation (re-wrapping data keys without re-encrypting data) and hygiene (zeroising, never logging, file
   permissions through the private-directory crate).
5. **What "automatic" means:** the default for the online and the offline backup, the configuration switch, and how
   `restore` and the offline `verify` detect and handle an encrypted copy, including a copy taken by an older binary.
6. **Tests and acceptance** (CI only): round trip, tamper of each part refused, wrong key refused, key rotation, a large
   file streamed with bounded memory, the three OS.
7. **Implementation plan:** at most three PR-sized steps with the crate of each change, and the operations guide section
   to add (`docs/guide-docs/guide/07-operations.md`, Backup).
8. **Open questions** that need the owner, each with a default.

## Do not

Change any code, test or CI file; redesign the online backup (R2a) or design the schedule (R2d) or point-in-time restore
(R2b) beyond boundary notes; roll your own cryptographic primitive.

## Observable acceptance

One new file `docs/dev-artifacts/design/backup-encryption.md`; every statement about the current code carries a path (and a
line where it matters); the open questions have defaults. `python -I scripts/ci/check_layout.py` OK. The final report lists
the sections, the decisions taken and the open questions.
