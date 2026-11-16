# Brief: independent review of the backup encryption design (release-1 R2c)

## Why

`docs/dev-artifacts/design/backup-encryption.md` was written by one executor from
`docs/dev-artifacts/prompts/release/18-r2c-backup-encryption-design.md`. The project cycle is design, independent review,
brief, implementation. You are the independent review: do not trust the author's claims, check them against the code, the
release plan (`docs/dev-artifacts/release-1/README.md`, `02-online-backup-and-encryption.md` section 3 and 6, including the
owner decision of 2026-11-16 recorded there) and the online backup design (`online-backup.md`, sections 4.5 and 4.6).

## What

1. **Verify every OBSERVED claim.** Open each cited `path:line`; check the crates and versions claimed to be in the
   dependency graph against `Cargo.lock` and the crate manifests, and every claim about the backup and restore paths, the
   manifests and the existing secret handling.
2. **Attack the cryptography as specified.** Nonce uniqueness under every path (retry, re-copy during the seal barrier,
   resumed or cancelled backups, key rotation, two backups at once, a copy taken by two binaries), key and nonce derivation,
   AEAD choice and its limits per key, truncation, reordering, substitution of whole files or chunks between backups,
   rollback to an older backup signed by the same key, manifest binding, what leaks in plaintext (sizes, names, counts,
   timing), key loss and wrong-key behaviour, zeroising and logging of secrets. For each: is the property stated and
   enforced? Write the missing case down. Never propose a home-made primitive.
3. **Check the key sources and "automatic"**: defaults, fail-closed behaviour when encryption is required and no key is
   configured, file permissions through the private-directory crate, behaviour of `restore` and offline `verify` on encrypted
   and unencrypted copies, and copies made by older binaries.
4. **Check consistency with `online-backup.md`** (manifest v2, layout, the extension point of 4.6): list every conflict as a
   finding and the design-side fix; do not edit the online backup design.
5. **Check the tests**: deterministic, bounded memory, the throughput budget on the CI runners, the three OS.
6. **Check the implementation plan** against the layout rules (7 entries per folder, 1000 lines per file; count folders from
   listings, never from another document), the crate of each change, any new dependency or workspace edge (an owner
   decision with the alternative that needs none), and the open questions and their defaults.

## Output

Edit `docs/dev-artifacts/design/backup-encryption.md` in place: fix every defect you can fix with certainty, and append a
final section "Review" (English, numbered findings: severity, what was wrong, evidence as `path:line`, what you changed or
what stays open for the owner). Findings you could not settle go to the open questions with a recommended default. Do not
change sound decisions or the structure; do not touch any other file. If the design is sound, say so and list what you
checked.

## Do not

Change any code, test or CI file; redesign the feature; edit other design documents (list conflicts as findings).
