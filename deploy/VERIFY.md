# Verifying a release archive

Verify the release artifacts before running a server binary, extracting a Rust
bundle, or installing either npm package. First obtain this `VERIFY.md` from
the **trusted release tag** (not merely beside the downloaded files) and use
that trusted copy for the checks below. Do not install/extract first and verify
later.

The release has six signed archives/attachments:

| Kind | Filename |
|---|---|
| Linux server | `shamir-server-<tag>-x86_64-unknown-linux-gnu.tar.gz` |
| macOS server | `shamir-server-<tag>-aarch64-apple-darwin.tar.gz` |
| Windows server | `shamir-server-<tag>-x86_64-pc-windows-msvc.zip` |
| Rust client source/workspace bundle | `shamir-client-bundle-<tag>.tar.gz` |
| TypeScript npm package | `shamir-client-ts-<tag>.tgz` |
| Native Node npm package (Windows x64 MSVC only) | `shamir-client-node-x86_64-pc-windows-msvc-<tag>.tgz` |

Each has `<archive>.sha256` in coreutils format (`<64 lowercase hex>  <filename>`) and `<archive>.bundle` containing the keyless Sigstore signature. Each client attachment also has a `<archive>.release-meta` sidecar with its release tag and source revision; the release attaches these metadata files too. The sidecars are not signed and are not bound by cosign.

The signatures need [cosign](https://docs.sigstore.dev/cosign/system_config/installation/)
3 or newer (`cosign version`); an older one can reject a good archive.

## Linux / macOS

Keep each archive, `.sha256`, and `.bundle` together. Verify the checksum **and
then** the signature for each file you will use, substituting its exact name:

```sh
sha256sum -c shamir-server-<tag>-<target>.tar.gz.sha256
cosign verify-blob --bundle shamir-server-<tag>-<target>.tar.gz.bundle \
  --certificate-identity "https://github.com/shamir-db/shamir-db/.github/workflows/release.yml@refs/tags/<tag>" \
  --certificate-oidc-issuer "https://token.actions.githubusercontent.com" \
  shamir-server-<tag>-<target>.tar.gz
```

Do not extract or install until both checks succeed. On macOS, use
`gsha256sum -c ...` (from coreutils) instead of `sha256sum`.

## Windows (PowerShell): fail-closed checksum and signature

Run this for every archive you intend to use, setting `$archive` to its exact
filename. It rejects malformed/mismatched checksum text, a wrong digest, a
missing signature bundle, or a failed `cosign` command. Do not continue on any
error. The file hash detects accidental corruption only; it does not establish
who supplied the file. The cosign verification below authenticates the exact
release workflow identity **and** GitHub Actions OIDC issuer.

```powershell
$ErrorActionPreference = 'Stop'
$archive = 'shamir-server-<tag>-x86_64-pc-windows-msvc.zip'
$checksumPath = "$archive.sha256"
$bundlePath = "$archive.bundle"

if (-not (Test-Path -LiteralPath $archive -PathType Leaf)) { throw "Missing archive: $archive" }
if (-not (Test-Path -LiteralPath $checksumPath -PathType Leaf)) { throw "Missing checksum: $checksumPath" }
if (-not (Test-Path -LiteralPath $bundlePath -PathType Leaf)) { throw "Missing signature bundle: $bundlePath" }
$checksum = [IO.File]::ReadAllText((Resolve-Path -LiteralPath $checksumPath))
if ($checksum -cnotmatch '\A([0-9a-f]{64})  ([^\r\n]+)\r?\n?\z') { throw 'Malformed sha256 sidecar' }
if ($Matches[2] -cne $archive) { throw "Checksum names '$($Matches[2])', expected '$archive'" }
$expected = $Matches[1]
$actual = (Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash.ToLowerInvariant()
if ($actual -cne $expected) { throw "SHA-256 mismatch for $archive" }

$identity = 'https://github.com/shamir-db/shamir-db/.github/workflows/release.yml@refs/tags/<tag>'
$issuer = 'https://token.actions.githubusercontent.com'
& cosign verify-blob --bundle $bundlePath --certificate-identity $identity --certificate-oidc-issuer $issuer $archive
if ($LASTEXITCODE -ne 0) { throw "cosign verification failed for $archive (exit $LASTEXITCODE)" }
```

Replace `<tag>` in both `$archive` and `$identity` with the exact release tag.
Keep both identity and issuer constraints: omitting either weakens the trust
check. Only after this succeeds may you extract the Rust/server archive or
install an npm tarball. For TypeScript by itself, verify and install only the
TypeScript tarball. For the combined Node + TypeScript install, verify both
package tarballs before running the single install command; the native Node
package's optional `@shamir/client` peer is needed for its named-field/builder
APIs:

```powershell
npm install .\shamir-client-node-x86_64-pc-windows-msvc-<tag>.tgz .\shamir-client-ts-<tag>.tgz
```

The Rust bundle is a source/workspace bundle, not a standalone `.crate`; after
verification, extract it and use `crates/client/shamir-client` as a path
dependency. The native Node attachment is built and verified only for Windows
x64 MSVC; no other native target is promised.

## What the checks prove

A `.sha256` file beside an archive can detect a damaged download, but an
attacker who replaces both archive and checksum can replace both values. The
Sigstore bundle plus `cosign verify-blob` with the exact release workflow
certificate identity and issuer establishes the expected signer; it is not a
substitute for checking the checksum.

The release workflow attaches each client archive, its `.sha256`, and its
`.release-meta` sidecar. Packaging records `tag=<tag>` and
`revision=<source-revision>` in `.release-meta`; it checks the filename, the
checksum file's digest and archive name, metadata, and required contents. The
Rust bundle also contains `RELEASE-MANIFEST` with the same `tag` and `revision`,
which the verifier checks. TypeScript and Node are validated against their
package contents instead; Node verification also checks the loader and native
module. The `.release-meta` sidecars are unsigned and are not bound by cosign;
treat them as informational packaging metadata, not authentication. The signed
`.bundle` authenticates the archive, not the sidecars.
