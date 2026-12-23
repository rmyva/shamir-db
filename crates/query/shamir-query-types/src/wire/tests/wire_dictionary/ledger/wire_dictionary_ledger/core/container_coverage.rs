use std::collections::{BTreeMap, BTreeSet};

use crate::wire::tests::wire_dictionary::scan::wire_dictionary_scan_tests::{Corpus, SnapAttr};
use crate::wire::tests::wire_dictionary::scan::wire_dictionary_scan_typegraph::reachable_syn;

use super::super::removal_register::surface_scan;
use super::detector::converted_types;
use super::named_only::{
    validate_named_only_helper_state, validate_named_only_helpers,
    validate_plain_struct_drift_proofs, validate_plain_unit_enum_drift_proofs,
};
use super::shard_checks::{expected_hooks, statuses, validate_hook_sets, validate_hooks};
use super::status::{
    pending_counts, validate_named_set, validate_stale_pending, Status, NAMED_ONLY_HELPERS,
    PLAIN_STRUCT_DRIFT_PROOFS, PLAIN_UNIT_ENUM_DRIFT_PROOFS,
};

#[derive(Debug, PartialEq, Eq)]
pub(in crate::wire::tests::wire_dictionary) struct LedgerReport {
    pub(in crate::wire::tests::wire_dictionary) named: usize,
    pub(in crate::wire::tests::wire_dictionary) pending_by_step: BTreeMap<u8, usize>,
    pub(in crate::wire::tests::wire_dictionary) classified: usize,
    pub(in crate::wire::tests::wire_dictionary) hooks: usize,
    pub(in crate::wire::tests::wire_dictionary) containers: usize,
    pub(in crate::wire::tests::wire_dictionary) covered: usize,
    pub(in crate::wire::tests::wire_dictionary) open: usize,
    pub(in crate::wire::tests::wire_dictionary) named_descendants: usize,
    /// Lane A1 (task #2031): the whole-product named-surface count of
    /// `wire_dictionary_ledger/removal_register/surface_scan.rs`, the
    /// mechanical counterpart of the per-type conversion evidence this report
    /// already counts. It is an inventory unit (product `*.rs` files under
    /// `crates/`), never a coverage claim; the register gate that ratchets it
    /// is `wire_dictionary_ledger/removal_register/register.rs`.
    pub(in crate::wire::tests::wire_dictionary) named_surface: usize,
}

pub(in crate::wire::tests::wire_dictionary) fn is_covered(
    states: &BTreeMap<String, Status>,
    descendants: &[&str],
) -> Result<(bool, Option<u8>), String> {
    let mut highest = None;
    for name in descendants {
        match states.get(*name) {
            Some(Status::Pending { step, .. }) => {
                highest = Some(highest.map_or(*step, |old: u8| old.max(*step)))
            }
            Some(Status::Converted | Status::Classified) => {}
            None => return Err(format!("unresolved named edge {name}")),
        }
    }
    Ok((highest.is_none(), highest))
}

pub(in crate::wire::tests::wire_dictionary) fn report(
    corpus: &Corpus,
) -> Result<LedgerReport, String> {
    let named = corpus
        .snapshot
        .types
        .iter()
        .filter(|(_, ty)| ty.verdict == "named")
        .map(|(name, _)| name.clone())
        .collect::<BTreeSet<_>>();

    // Conversion is established before ledger validation so a moved type may
    // leave its shard; stale entries are still rejected with their real file.
    let converted = converted_types(corpus)?;
    let mut states = statuses()?;
    for (helper, _) in NAMED_ONLY_HELPERS {
        validate_named_only_helper_state(helper, &states, &converted)?;
    }
    for (name, _) in PLAIN_STRUCT_DRIFT_PROOFS {
        if converted.contains(*name) {
            return Err(format!(
                "plain-struct drift proof {name} is also detected as converted"
            ));
        }
        if !matches!(states.get(*name), Some(Status::Classified)) {
            return Err(format!("plain-struct drift proof {name} is not classified"));
        }
    }
    for (name, _) in PLAIN_UNIT_ENUM_DRIFT_PROOFS {
        if converted.contains(*name) {
            return Err(format!(
                "plain-unit-enum drift proof {name} is also detected as converted"
            ));
        }
        if !matches!(states.get(*name), Some(Status::Classified)) {
            return Err(format!(
                "plain-unit-enum drift proof {name} is not classified"
            ));
        }
    }
    validate_named_only_helpers(corpus, &states, &converted)?;
    validate_plain_struct_drift_proofs(corpus)?;
    validate_plain_unit_enum_drift_proofs(corpus)?;
    validate_stale_pending(&states, &converted)?;
    for name in &converted {
        states.insert(name.clone(), Status::Converted);
    }
    validate_named_set(&named, &states)?;

    let hooks = computed_hooks(corpus, &converted)?;
    let expected = expected_hooks()?;
    validate_hooks(
        &hooks
            .iter()
            .map(|(owner, hook)| (owner.as_str(), hook.as_str()))
            .collect::<Vec<_>>(),
    )?;
    validate_hook_sets(&expected, &hooks, &converted)?;

    let indexed = corpus
        .snapshot
        .types
        .iter()
        .filter(|(_, ty)| ty.crate_name == "shamir-query-types" && ty.verdict == "indexed")
        .map(|(name, _)| name.clone())
        .collect::<Vec<_>>();
    let mut containers = Vec::new();
    let mut non_containers = BTreeSet::new();
    let mut graphs = BTreeMap::new();
    for candidate in &indexed {
        let graph = reachable_syn(corpus, &[candidate])
            .map_err(|error| format!("indexed entry {candidate} has unresolved edge: {error}"))?;
        if graph.iter().any(|name| named.contains(name)) {
            containers.push(candidate.clone());
            graphs.insert(candidate.clone(), graph);
        } else {
            non_containers.insert(candidate.clone());
        }
    }
    let indexed_set = indexed.iter().cloned().collect::<BTreeSet<_>>();
    let container_set = containers.iter().cloned().collect::<BTreeSet<_>>();
    if container_set
        .union(&non_containers)
        .cloned()
        .collect::<BTreeSet<_>>()
        != indexed_set
        || !container_set.is_disjoint(&non_containers)
    {
        return Err(
            "indexed snapshot classification does not partition into containers and non-containers"
                .into(),
        );
    }

    let (mut covered, mut open) = (0, 0);
    let mut union = BTreeSet::new();
    for container in &containers {
        let graph = graphs
            .get(container)
            .ok_or_else(|| format!("missing graph for container {container}"))?;
        let descendants = graph
            .iter()
            .filter(|name| named.contains(*name))
            .map(String::as_str)
            .collect::<Vec<_>>();
        union.extend(descendants.iter().map(|name| (*name).to_owned()));
        let (is_closed, highest) = is_covered(&states, &descendants)
            .map_err(|error| format!("container {container} has unresolved edge {error}"))?;
        if is_closed {
            covered += 1;
        } else {
            open += 1;
            eprintln!(
                "container {container}: open, highest pending step {}",
                highest.unwrap_or(0)
            );
        }
    }

    // Coverage totals are derived from the current graph, so literal totals add no safety.
    // The scanner and set invariants fail closed when a new container or descendant appears.
    if covered + open != containers.len() {
        return Err(format!(
            "container coverage partition mismatch: covered={covered} open={open} containers={}",
            containers.len()
        ));
    }
    let report = LedgerReport {
        named: named.len(),
        pending_by_step: pending_counts(&states),
        classified: states
            .values()
            .filter(|status| matches!(status, Status::Classified))
            .count(),
        hooks: hooks.len(),
        containers: containers.len(),
        covered,
        open,
        named_descendants: union.len(),
        named_surface: surface_scan::workspace_total()?,
    };
    eprintln!(
        "ratchet named={} pending={:?} classified={} converted={} hooks={} containers={} covered={} open={} named_descendants={} named_surface={}",
        report.named,
        report.pending_by_step,
        report.classified,
        converted.len(),
        report.hooks,
        report.containers,
        report.covered,
        report.open,
        report.named_descendants,
        report.named_surface
    );
    Ok(report)
}

pub(in crate::wire::tests::wire_dictionary) fn computed_hooks(
    corpus: &Corpus,
    converted: &BTreeSet<String>,
) -> Result<BTreeSet<(String, String)>, String> {
    let mut hooks = BTreeSet::new();
    for (name, snapshot) in &corpus.snapshot.types {
        if snapshot
            .serde
            .iter()
            .any(|attr| attr.name == "remote" && attr.value.as_deref() != Some("Self"))
        {
            return Err(format!("unsupported remote attribute on snapshot type {name}: only exact `remote = Self` with manual trait impls is supported"));
        }
        if snapshot.crate_name != "shamir-query-types"
            || !matches!(snapshot.verdict.as_str(), "named" | "indexed")
        {
            continue;
        }
        add_hooks(&mut hooks, name, &snapshot.serde);
        for field in &snapshot.fields {
            add_hooks(
                &mut hooks,
                &format!("{name}.field.{}", field.name),
                &field.serde,
            );
        }
        for variant in &snapshot.variants {
            let owner = format!("{name}.variant.{}", variant.name);
            add_hooks(&mut hooks, &owner, &variant.serde);
            for field in &variant.fields {
                add_hooks(
                    &mut hooks,
                    &format!("{owner}.field.{}", field.name),
                    &field.serde,
                );
            }
        }
        if snapshot.verdict == "named" && snapshot.impl_kind == "hand_written" {
            hooks.insert((name.clone(), "manual_serialize".into()));
            hooks.insert((name.clone(), "manual_deserialize".into()));
        }
    }
    hooks.retain(|(owner, _)| !converted.contains(owner.split('.').next().unwrap_or(owner)));
    Ok(hooks)
}

fn add_hooks(out: &mut BTreeSet<(String, String)>, owner: &str, attrs: &[SnapAttr]) {
    for attr in attrs {
        if matches!(
            attr.name.as_str(),
            "with"
                | "serialize_with"
                | "deserialize_with"
                | "flatten"
                | "from"
                | "into"
                | "try_from"
                | "remote"
        ) {
            out.insert((owner.to_owned(), attr.name.clone()));
        }
    }
}

pub(in crate::wire::tests::wire_dictionary) fn check(corpus: &Corpus) -> Result<(), String> {
    report(corpus).map(|_| ())
}
