# Compatibility policy: observed facts and proposed guarantees

This page records checked-in implementation facts and the release policy settled below; implementation work may remain in progress. An alpha version does not itself imply cross-version compatibility.

## Current implementation facts

### Release stages and wire-version negotiation

The workspace version in the release workflow is `0.1.0-alpha.1`. The workflow marks pushed `v*` releases as prereleases and checks Cargo workspace versions (`.github/workflows/release.yml:25–30,332–363`). The changelog says alpha-to-alpha compatibility is not guaranteed and no stable release has been published (`CHANGELOG.md:5–15`). The release workflow does not define an RC stage.

There are distinct protocol version axes:

- The authentication handshake server currently supports version 2 only (`SUPPORTED_HANDSHAKE_PROTO_VERSIONS`, `crates/server/shamir-sync/src/version.rs:25–29`). Unknown versions are rejected before Argon2id work (`version.rs:71–80`).
- The query language currently advertises version 5 (`CURRENT_QUERY_LANG_VERSION`, `crates/query/shamir-query-types/src/wire/db_message.rs:23–49`); the server supports `[5]` only (`SUPPORTED_QUERY_LANG_VERSIONS`, `crates/server/shamir-sync/src/version.rs:31–36`). Unsupported versions receive a typed `unsupported_query_version` error before database execution (`crates/server/shamir-server/src/engine/db_handler/repo_admin/execute.rs:147–153`). Version 4 introduced typed options and strict unknown-field handling; version 5 introduced the field-ID/scope request grammar and the flat typed numeric error response; v4 and older are rejected (`db_message.rs:33–49`; `version.rs:53–57`).

These are current supported versions, not a promise that the server supports current and previous versions across future releases. For each release, only handshake and query-language versions with compatibility tests are supported; no automatic current-plus-previous policy applies. No general multi-version deprecation window is encoded in the release workflow.

### On-disk and interchange formats

The code has component-level markers, not one universal compatibility guarantee. The data-directory format epoch is a separate marker. Observed writers and readers:

| Format | Current observed behavior | Evidence |
|---|---|---|
| WAL entry | Writes magic `WAL2`, version 5 (a postcard body that records which table incarnation the ops belong to); decoder accepts versions 4 and 5. A version 4 entry records no incarnation, so it applies by table name. Versions 1-3 (bincode) are refused by name; unknown versions fail. A version 4 server refuses a version 5 entry, so a downgrade needs an empty journal. | `crates/storage/shamir-wal/src/entry/wal_entry_v2.rs` |
| WAL segment sidecar | Writes `WMT3`; valid `WMT2` is recognized as a legacy sealed segment, but lacks the pin state and requires replay. | `crates/storage/shamir-wal/src/entry/segment_meta.rs:52–65,117–145` |
| Data-directory epoch | `BASE_FORMAT_EPOCH = 1`, `CURRENT_FORMAT_EPOCH = 1`; migration module registry is empty. | `crates/server/shamir-sync/src/format_stamp/model/epochs.rs:1–8`; `.../format_stamp/migration/registry.rs:1–6` |
| Offline backup manifest | Offline writer emits format version 1; decoder accepts versions 1 and 2. Version 2 includes optional `format_epoch` fields. | Writer `crates/server/shamir-sync/src/sync/durability/backup/offline.rs:514–527,335–336`; decoder and v2 fields `.../backup/online/manifest.rs:115–128,137–147` |
| Online backup manifest | Writer emits format version 2 (`MANIFEST_FORMAT_VERSION_V2`); `build_v2` constructs an online manifest and the online backup protocol encodes and writes it. Decoder accepts versions 1 and 2. | `crates/server/shamir-sync/src/sync/durability/backup/online/manifest.rs:15–16,137–177`; writer path `.../backup/online/protocol.rs:877–896` |
| Replication seed | Exporter writes `format_version: 1`, `codec_version: 1`; verifier requires both to equal 1. | `crates/server/shamir-sync/src/sync/replication_seed/export/exporter.rs:359–360`; `.../verify/verifier.rs:39–52`; manifest fields `.../artifact/manifest.rs:8–24` |
| Logical dump | `DumpWriter::new` validates the header before writing; header validation requires format version 1. `DumpReader` checks framing version and validates the decoded header. | Writer `crates/server/shamir-sync/src/sync/replication_seed/artifact/logical_dump/stream/writer.rs:113–119`; header validator `.../artifact/logical_dump/header.rs:21–28`; reader `.../artifact/logical_dump/stream/reader.rs:27–40,94–96` |
| Vector-index snapshot | Current snapshot codec writes format version 2 and retains a legacy decode path. | `crates/index/shamir-vector/src/snapshot/codec.rs:37,509,543`; `.../snapshot/legacy.rs:17–32,67–95` |

`bincode` 1.3.3 is used for persisted WAL and other durable structures. The project’s `deny.toml` records the unmaintained advisory RUSTSEC-2025-0141, says 3.0.0 is a tombstone/no safe upgrade, and says migration affects durable formats (`deny.toml:55–67`). **PROPOSED, owner decision pending:** decide whether to keep the current codec with an exception or migrate durable uses through separately versioned formats; do not treat either option as settled here.

### Public APIs, query/OQL and configuration

Rust, TypeScript, Node/napi and WASM clients exist. For the Rust API actually distributed, compare compatibility against the previous released source tag, not crates.io; the first released source establishes the baseline, and internal-only crates are excluded. A crate need not be published for this comparison. The `semver` CI job runs `cargo-semver-checks` for this comparison (`scripts/ci/gates/compiled/semver_check.py` holds the crate list and the baseline rule): while a version has a pre-release suffix it reports breaking changes without failing, afterwards it fails. The release workflow does not define a public API compatibility window.

The query wire format has the explicit `query_version` mechanism above. This does not establish a general compatibility ledger for query builders or OQL. Configuration is strict in observed areas: unknown top-level config sections and invalid logging levels are rejected; batch request types deny unknown fields (`crates/server/shamir-server/src/boot/config.rs:520–525`; `crates/query/shamir-query-types/src/ops/batch/req/batch_limits.rs:32–34`). Do not assume that an older binary ignores a newer key. Announce breaking public API, OQL, or configuration changes in the changelog with migration instructions before removal; there is no fixed deprecation period across these different surfaces.

### Upgrade and downgrade evidence

The release-1 plan requires a compatibility promise beginning at the first-release epoch (`docs/dev-artifacts/release-1/06-deferred-and-non-goals.md:62–75`). Current base/current epoch values are both 1, but the format migration registry is empty; those facts do not prove that every earlier catalog can be migrated. The operator guide documents the existing workflow: stop service, make a backup, run `format-migrate`, run `doctor`, then start only after success. It explicitly says pre-release data before the first stamped release requires logical export/import rather than in-place upgrade (`docs/guide-docs/guide/07-operations.md:2275–2323`). The changelog states that alpha-to-alpha in-place upgrade is not supported (`CHANGELOG.md:13`).

Rollback means restoring the verified pre-upgrade copy, not opening a modified newer-format data directory with an older binary (`docs/dev-artifacts/release-1/01-versioning-and-migrations.md:130–134`; deferred-work requirement `06-deferred-and-non-goals.md:67–75`). Replication seed is offline recovery into a new follower repository, explicitly not promotion or failover (`docs/guide-docs/guide/09-seed-recovery.md:5–15,30–42`).

## Compatibility boundary — settled release policy

Data compatibility begins at the first released format epoch. Arbitrary pre-release catalogs are not covered; use logical export/import for data from before the first release. Restore a verified pre-upgrade copy to roll back; do not open a modified newer-format data directory with an older binary. See [operations](./guide/07-operations.md) and [first-release boundaries](./guide/first-release-boundaries.md).

- The first released format epoch is the data-compatibility baseline. It does not cover arbitrary pre-release catalogs; migrate those by logical export/import. The current epoch and empty migration registry do not establish compatibility with every earlier catalog.
- **Release stages:** current alpha status is not a compatibility promise. Only handshake and query-language versions covered by compatibility tests are supported for a release; there is no automatic current-plus-previous promise. RC or release publication and setting versions remain owner decisions.
- **Protocol:** publish the tested handshake/query-language versions for each release. Support is limited to versions with compatibility tests; there is no automatic current-plus-previous window.
- Backward in-place data migration is not supported as a rollback path; restore the verified pre-upgrade copy. See [operations](./guide/07-operations.md) and [first-release boundaries](./guide/first-release-boundaries.md).
- **Client APIs, query/OQL and config:** compare the Rust API actually distributed against the previous released source tag (not crates.io), exclude internal-only crates, and use the first released source as the baseline. Publication is not a prerequisite. For breaking public API, OQL, or configuration changes, announce them in the changelog with migration instructions before removal. No fixed deprecation time applies across unrelated surfaces.
- **Announcements:** breaking public API, OQL, and configuration changes are announced in the changelog with migration instructions before removal. No fixed deprecation time is set across these surfaces.
- Release distribution: prepare checksummed release attachments and test clean-consumer installation for the Rust source bundle, TypeScript package, and native Node package. Archive target availability is stated separately from runtime support; the currently built archive triples are listed in the release reference. This preparation does not authorize registry publication.
- **Client distribution attachments (no registry package exists):** there is no crates.io or npm publication for any client; take the checksummed release attachment built from the same release source instead, and verify it before use with `sha256sum -c <attachment>.sha256`. Each attachment also carries a `.release-meta` sidecar recording the release tag and source revision it was built from; the packaging workflow rejects an attachment whose filename, digest, sidecar or internal manifest disagrees with the release.
  - **Rust `shamir-client`:** use the `shamir-client-bundle-<tag>.tar.gz` source/workspace bundle. Unpack it and reference the client crate as a path dependency (`path = "<unpacked>/crates/client/shamir-client"`); every workspace-relative dependency resolves inside the bundle, so do not substitute a lone `.crate`.
  - **TypeScript `@shamir/client`:** install the `shamir-client-ts-<tag>.tgz` tarball as a local npm package; it contains the generated JS and declarations for the root and `./browser` exports, and needs no Rust toolchain.
  - **Native Node `shamir-client`:** install the `shamir-client-node-<target>-<tag>.tgz` tarball labeled for your platform. Only Windows x64 MSVC is built and verified today; no prebuilt support is promised for any other OS/CPU/ABI target.
- **PROPOSED, owner decision pending — bincode:** decide between retaining the dependency with a documented maintenance exception and migrating durable formats. Neither is adopted as policy here.
- **Supported platforms and documentation language:** use English as the release reference for installation, recovery, and limits; retain the existing Russian guides. Advertise the archive targets listed in [First-release boundaries](./guide/first-release-boundaries.md), without inferring a runtime floor. Declare a runtime floor only after ABI inspection and execution on that floor.

Related documents: [first-release boundaries](./guide/first-release-boundaries.md), [hard-limit reference](./LIMITS_REFERENCE.md), [known limitations](./KNOWN_LIMITATIONS.md), [operator facts](./guide/operator-facts.md).
