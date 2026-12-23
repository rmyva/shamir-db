use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use crate::wire::tests::wire_dictionary::scan::wire_dictionary_scan_tests::corpus;

pub(in crate::wire::tests::wire_dictionary) use super::status::Status;

pub(in crate::wire::tests::wire_dictionary) fn expected_hooks(
) -> Result<BTreeSet<(String, String)>, String> {
    parse_hook_inventory(include_str!("../../hooks.txt"))
}

pub(in crate::wire::tests::wire_dictionary) fn parse_hook_inventory(
    text: &str,
) -> Result<BTreeSet<(String, String)>, String> {
    let mut rows = BTreeSet::new();
    let mut previous: Option<(String, String)> = None;
    for (line_index, line) in text.lines().enumerate() {
        let line = line.trim_end_matches('\r');
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut columns = line.split('\t');
        let owner = columns.next().unwrap_or_default();
        let hook = columns.next().unwrap_or_default();
        if owner.is_empty()
            || hook.is_empty()
            || owner.trim() != owner
            || hook.trim() != hook
            || columns.next().is_some()
        {
            return Err(format!(
                "invalid hook identity at line {}: expected owner<TAB>hook",
                line_index + 1
            ));
        }
        let row = (owner.to_owned(), hook.to_owned());
        if previous.as_ref().is_some_and(|last| last >= &row) {
            return Err(format!(
                "hook identities are not strictly sorted and unique at line {}: {}\t{}",
                line_index + 1,
                owner,
                hook
            ));
        }
        previous = Some(row.clone());
        rows.insert(row);
    }
    Ok(rows)
}

pub(in crate::wire::tests::wire_dictionary) fn validate_hook_sets(
    expected: &BTreeSet<(String, String)>,
    actual: &BTreeSet<(String, String)>,
    converted: &BTreeSet<String>,
) -> Result<(), String> {
    let is_retained = |(owner, _): &(String, String)| {
        !converted.contains(owner.split('.').next().unwrap_or(owner))
    };
    let expected = expected
        .iter()
        .filter(|entry| is_retained(entry))
        .collect::<BTreeSet<_>>();
    let actual = actual
        .iter()
        .filter(|entry| is_retained(entry))
        .collect::<BTreeSet<_>>();
    let missing = expected
        .difference(&actual)
        .map(|(owner, hook)| format!("{owner}\t{hook}"))
        .collect::<Vec<_>>();
    let unexpected = actual
        .difference(&expected)
        .map(|(owner, hook)| format!("{owner}\t{hook}"))
        .collect::<Vec<_>>();
    if missing.is_empty() && unexpected.is_empty() {
        return Ok(());
    }
    Err(format!(
        "hooks.txt: missing [{}]; unexpected [{}]",
        missing.join(", "),
        unexpected.join(", ")
    ))
}

pub(in crate::wire::tests::wire_dictionary) fn validate_hooks(
    hooks: &[(&str, &str)],
) -> Result<(), String> {
    let corpus = corpus();
    for (owner, hook) in hooks {
        if !matches!(
            *hook,
            "manual_serialize"
                | "manual_deserialize"
                | "with"
                | "serialize_with"
                | "deserialize_with"
                | "flatten"
                | "from"
                | "into"
                | "try_from"
                | "remote"
                | "WireCodec"
        ) {
            return Err(format!("unknown wire hook `{hook}` on {owner}"));
        }
        let base = owner.split('.').next().unwrap_or(owner);
        let snapshot = corpus
            .snapshot
            .types
            .get(base)
            .ok_or_else(|| format!("wire hook `{hook}` has non-snapshot owner {owner}"))?;
        if *hook == "remote" {
            if *owner != base {
                return Err(format!("unsupported remote attribute owner {owner}: remote is only valid on the pinned type"));
            }
            if snapshot.serde.iter().any(|attr| attr.name == "remote")
                && corpus
                    .scan
                    .get(base)
                    .is_none_or(|entry| entry.container.remote.as_deref() != Some("Self"))
            {
                return Err(format!("unsupported remote attribute on {owner}: only exact source `remote = Self` with manual trait impls is accepted"));
            }
            if snapshot.impl_kind != "hand_written" {
                return Err(format!("unsupported remote attribute on {owner}: remote requires manual Serialize/Deserialize implementation"));
            }
        }
    }
    Ok(())
}

pub(in crate::wire::tests::wire_dictionary) fn statuses() -> Result<BTreeMap<String, Status>, String>
{
    let named = corpus()
        .snapshot
        .types
        .iter()
        .filter(|(_, ty)| ty.verdict == "named")
        .map(|(name, _)| name.clone())
        .collect::<BTreeSet<_>>();
    let directory = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("src/wire/tests/wire_dictionary/ledger/shards");
    let entries = std::fs::read_dir(&directory)
        .map_err(|error| format!("cannot read {}: {error}", directory.display()))?;
    let mut shards = Vec::new();
    for entry in entries {
        let path = entry
            .map_err(|error| {
                format!(
                    "cannot read shard entry in {}: {error}",
                    directory.display()
                )
            })?
            .path();
        if path.extension().and_then(|extension| extension.to_str()) != Some("txt") {
            continue;
        }
        let name = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .ok_or_else(|| format!("invalid shard path {}", path.display()))?
            .to_owned();
        let text = std::fs::read_to_string(&path)
            .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
        let names = text
            .split_whitespace()
            .map(str::to_owned)
            .collect::<Vec<String>>();
        if names.is_empty() {
            return Err(format!("pending shard {} is empty", path.display()));
        }
        shards.push((name, names));
    }
    shards.sort_by(|left, right| left.0.cmp(&right.0));
    let values = shards
        .iter()
        .map(|(_, names)| names.iter().map(String::as_str).collect::<Vec<&str>>())
        .collect::<Vec<_>>();
    let references = shards
        .iter()
        .zip(values.iter())
        .map(|((name, _), names)| (name.as_str(), names.as_slice()))
        .collect::<Vec<_>>();
    super::status::statuses_from_shards_classified(
        &references,
        super::status::TERMINALS,
        super::status::NAMED_ONLY_HELPERS,
        super::status::PLAIN_STRUCT_DRIFT_PROOFS,
        super::status::PLAIN_UNIT_ENUM_DRIFT_PROOFS,
        &named,
    )
}

pub(in crate::wire::tests::wire_dictionary) fn statuses_from_shards(
    shards: &[(&str, &[&str])],
    terminals: &[&str],
    named: &BTreeSet<String>,
) -> Result<BTreeMap<String, Status>, String> {
    super::status::statuses_from_shards_classified(shards, terminals, &[], &[], &[], named)
}

pub(in crate::wire::tests::wire_dictionary) fn statuses_from_shards_classified(
    shards: &[(&str, &[&str])],
    terminals: &[&str],
    helpers: &[(&str, &str)],
    proofs: &[(&str, &str)],
    enum_proofs: &[(&str, &str)],
    named: &BTreeSet<String>,
) -> Result<BTreeMap<String, Status>, String> {
    super::status::statuses_from_shards_classified(
        shards,
        terminals,
        helpers,
        proofs,
        enum_proofs,
        named,
    )
}
