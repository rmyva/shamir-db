//! Windows-aware path comparison: lexical containment and equality.
//!
//! On Windows, separator spelling (`/` vs `\`) and letter case do not
//! distinguish paths, so components are compared by their lower case; on Unix
//! the exact spelling decides. A name that is not valid Unicode is compared by
//! its bytes, without lossy conversion.

use std::path::{Component, Path};

/// Whether one path component equals another under the platform's rules.
fn same_component(a: Component<'_>, b: Component<'_>) -> bool {
    if cfg!(windows) {
        let (a, b) = (a.as_os_str(), b.as_os_str());
        match (a.to_str(), b.to_str()) {
            (Some(a), Some(b)) => a.to_lowercase() == b.to_lowercase(),
            _ => a
                .as_encoded_bytes()
                .eq_ignore_ascii_case(b.as_encoded_bytes()),
        }
    } else {
        a.as_os_str() == b.as_os_str()
    }
}

/// Whether `child` lies inside (or equals) `parent`, compared component by
/// component: case-insensitive on Windows, exact elsewhere. Purely
/// lexical — the filesystem is not consulted.
pub(in super::super) fn contained_by(child: &Path, parent: &Path) -> bool {
    if cfg!(windows) {
        let mut descendant = child.components();
        parent
            .components()
            .all(|p| descendant.next().is_some_and(|c| same_component(c, p)))
    } else {
        child.starts_with(parent)
    }
}

/// Lexical equality of two paths: per-component on Windows (so `/` and `\`,
/// and letter case, do not matter), exact elsewhere. No filesystem is
/// consulted by default; if the spellings differ on Windows, two existing
/// files are compared canonically, which also recognises links and short
/// names. Aliases of files that do not exist yet stay unrecognised.
pub(in super::super) fn same_path(a: &Path, b: &Path) -> bool {
    let lexical = |a: &Path, b: &Path| {
        if cfg!(windows) {
            let mut right = b.components();
            a.components()
                .all(|x| right.next().is_some_and(|y| same_component(x, y)))
                && right.next().is_none()
        } else {
            a == b
        }
    };
    if !lexical(a, b) && cfg!(windows) {
        if let (Ok(a), Ok(b)) = (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
            return a == b;
        }
    }
    lexical(a, b)
}
