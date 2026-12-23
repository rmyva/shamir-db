//! Lane A1 (task #2031): the mechanical whole-product named-surface count
//! that sits NEXT TO the conversion detector of
//! `../wire_dictionary_ledger/core/detector.rs:129-175`.
//!
//! The detector answers "is this snapshot type converted?" from
//! `wire_codec(named_with)` / `serde(remote = "Self")` evidence. That count
//! is per snapshot type and cannot see a named writer that never appears in
//! the dictionary: `rmp_serde::to_vec_named`, `rmp_serde::encode::write_named`,
//! an explicit `BodyCodec::Named` selection or a `named_with` escape hatch
//! added anywhere in the product.
//!
//! This module answers the complementary question — "how much named
//! serialization does the product still contain?" — by counting the four
//! literal spellings of report §1.3 over every PRODUCT `*.rs` file under
//! `crates/` (the same four tokens, so the number is a superset of the
//! detector's evidence, never a substitute for it). The count is an
//! inventory unit, not a coverage percentage: comments and doc links count
//! too, exactly as the report's reproducible count defines it.
//!
//! The register's exemption manifest claims the same hits one by one:
//! [`occurrences`] keys each of them by file, enclosing `fn`, token and line.
//!
//! Product means: no `tests` / `benches` / `examples` / `node_modules` /
//! `dist` / `target` path segment, no dot-directory and no `*_tests.rs` /
//! `*_test.rs` file name. Test trees legitimately carry captured named bytes
//! as refusal stimuli (report §1.3) and are counted by the removal register's
//! `fixture` identities instead; an installed `node_modules` must not move
//! the number.
//!
//! Rows are keyed by `<group>/<crate>` + token, not by file, so a file that
//! merely MOVES inside its crate never disturbs the ratchet while a crate
//! that gains a named writer does.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use crate::wire::tests::wire_dictionary::scan::wire_dictionary_scan_source::collect_rs_files;

/// The four named-form spellings counted over the product (report §1.3:
/// "`to_vec_named`, `write_named` or `BodyCodec::Named`", plus the
/// `wire_codec(named_with)` derive escape hatch, which is what report §1.1
/// names as the one attribute that keeps a named mirror alive).
pub(in crate::wire::tests::wire_dictionary) const NAMED_TOKENS: &[&str] = &[
    "to_vec_named",
    "write_named",
    "BodyCodec::Named",
    "named_with",
];

/// Directory names whose files are executables, fixtures or build output,
/// never product code: a CI run that installed `node_modules` must not change
/// the count, and neither must a `dist/` bundle.
const NON_PRODUCT_SEGMENTS: &[&str] = &[
    "tests",
    "benches",
    "examples",
    "node_modules",
    "dist",
    "target",
];

/// `(group/crate, token)` → non-overlapping hit count over the product tree.
pub(in crate::wire::tests::wire_dictionary) type SurfaceTokens = BTreeMap<(String, String), usize>;

/// Where one named-token hit sits.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(in crate::wire::tests::wire_dictionary) struct Occurrence {
    pub(in crate::wire::tests::wire_dictionary) path: String,
    pub(in crate::wire::tests::wire_dictionary) symbol: String,
    pub(in crate::wire::tests::wire_dictionary) token: String,
    pub(in crate::wire::tests::wire_dictionary) line: String,
}

/// Occurrence → number of hits.
pub(in crate::wire::tests::wire_dictionary) type Occurrences = BTreeMap<Occurrence, usize>;

/// Repository root resolved from this crate's manifest directory.
pub(in crate::wire::tests::wire_dictionary) fn workspace_root() -> Result<PathBuf, String> {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(3)
        .map(Path::to_path_buf)
        .ok_or_else(|| "workspace root unavailable for the named-surface scan".to_string())
}

/// True when a `crates/`-relative path belongs to the product surface.
fn is_product_path(relative: &str) -> bool {
    let segments = relative.split('/').collect::<Vec<_>>();
    let Some((file, directories)) = segments.split_last() else {
        return false;
    };
    !file.ends_with("_tests.rs")
        && !file.ends_with("_test.rs")
        && !directories
            .iter()
            .any(|segment| NON_PRODUCT_SEGMENTS.contains(segment) || segment.starts_with('.'))
}

/// `<group>/<crate>` prefix of a `crates/`-relative path.
fn crate_key(relative: &str) -> String {
    let mut segments = relative.split('/');
    let group = segments.next().unwrap_or_default();
    match segments.next() {
        Some(crate_name) => format!("{group}/{crate_name}"),
        None => group.to_string(),
    }
}

/// Non-overlapping occurrence count of `token` in `text`.
fn hits(text: &str, token: &str) -> usize {
    text.match_indices(token).count()
}

/// Pure form of [`scan_workspace`]: `(relative path under `crates/`, source)`
/// pairs.
pub(in crate::wire::tests::wire_dictionary) fn surface_tokens(
    sources: &[(String, String)],
) -> SurfaceTokens {
    let mut counts = SurfaceTokens::new();
    for (relative, text) in sources {
        if !is_product_path(relative) {
            continue;
        }
        let crate_name = crate_key(relative);
        for token in NAMED_TOKENS {
            let found = hits(text, token);
            if found > 0 {
                *counts
                    .entry((crate_name.clone(), (*token).to_string()))
                    .or_insert(0) += found;
            }
        }
    }
    counts
}

/// Every product `*.rs` file as `(path relative to `crates/`, source)`.
pub(in crate::wire::tests::wire_dictionary) fn product_sources(
    root: &Path,
) -> Result<Vec<(String, String)>, String> {
    let crates = root.join("crates");
    let mut files = Vec::new();
    collect_rs_files(&crates, &mut files)?;
    files.sort();
    let mut sources = Vec::new();
    for file in files {
        let relative = file
            .strip_prefix(&crates)
            .map_err(|error| format!("cannot relativize {}: {error}", file.display()))?
            .to_string_lossy()
            .replace('\\', "/");
        if !is_product_path(&relative) {
            continue;
        }
        let text = std::fs::read_to_string(&file)
            .map_err(|error| format!("cannot read {}: {error}", file.display()))?;
        sources.push((relative, text));
    }
    Ok(sources)
}

/// The whole-product named-surface count over every product `*.rs` file.
pub(in crate::wire::tests::wire_dictionary) fn scan_workspace(
    root: &Path,
) -> Result<SurfaceTokens, String> {
    Ok(surface_tokens(&product_sources(root)?))
}

/// The name declared by the `fn` on `line`, if it declares one.
fn declared_fn(line: &str) -> Option<&str> {
    let line = line.trim_start();
    if line.starts_with("//") {
        return None;
    }
    let (at, _) = line
        .match_indices("fn ")
        .find(|(at, _)| *at == 0 || line[..*at].ends_with(' '))?;
    let name = line[at + 3..]
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .next()?;
    (!name.is_empty()).then_some(name)
}

/// Pure occurrence inventory of the product files among `sources`. A hit is
/// keyed by the repository path, the nearest `fn` declared at or above the
/// line (`-` for a comment or a file-level line), the token and the trimmed
/// line; the value counts the hits sharing that key.
pub(in crate::wire::tests::wire_dictionary) fn occurrences(
    sources: &[(String, String)],
) -> Occurrences {
    let mut found = Occurrences::new();
    for (relative, text) in sources {
        if !is_product_path(relative) {
            continue;
        }
        let mut symbol = "-";
        for line in text.lines() {
            if let Some(name) = declared_fn(line) {
                symbol = name;
            }
            let trimmed = line.trim();
            for token in NAMED_TOKENS {
                let count = hits(trimmed, token);
                if count == 0 {
                    continue;
                }
                let key = Occurrence {
                    path: format!("crates/{relative}"),
                    symbol: if trimmed.starts_with("//") {
                        "-".to_string()
                    } else {
                        symbol.to_string()
                    },
                    token: (*token).to_string(),
                    line: trimmed.to_string(),
                };
                *found.entry(key).or_insert(0) += count;
            }
        }
    }
    found
}

/// Total hits of a [`SurfaceTokens`] map.
pub(in crate::wire::tests::wire_dictionary) fn total(counts: &SurfaceTokens) -> usize {
    counts.values().sum()
}

/// Cached whole-product total, so the ledger report can print it next to the
/// detector's counts without re-walking the tree per test.
pub(in crate::wire::tests::wire_dictionary) fn workspace_total() -> Result<usize, String> {
    static CACHE: OnceLock<Result<usize, String>> = OnceLock::new();
    CACHE
        .get_or_init(|| scan_workspace(&workspace_root()?).map(|counts| total(&counts)))
        .clone()
}

/// Read the register's probe files as `path → source` pairs. A file that no
/// longer exists reads as empty.
pub(in crate::wire::tests::wire_dictionary) fn read_sources(
    root: &Path,
    paths: &BTreeSet<String>,
) -> Result<BTreeMap<String, String>, String> {
    let mut sources = BTreeMap::new();
    for path in paths {
        let full = root.join(path);
        let text = match std::fs::read_to_string(&full) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(error) => {
                return Err(format!(
                    "cannot read probe file {}: {error}",
                    full.display()
                ))
            }
        };
        sources.insert(path.clone(), text);
    }
    Ok(sources)
}
