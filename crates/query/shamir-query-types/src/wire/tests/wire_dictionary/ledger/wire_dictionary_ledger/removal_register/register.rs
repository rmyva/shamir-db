//! Lane A1 (task #2031, plan §4 item 1): the machine-checkable removal
//! register of the legacy named NETWORK surface.
//!
//! Report §4 item 1 asks for identities — not a total, not a grep baseline —
//! and for four counters that are each exactly zero at release:
//!
//! 1. live named emitters,
//! 2. live named acceptors,
//! 3. selectors and public knobs,
//! 4. positive legacy-network fixture obligations.
//!
//! The data file `named_surface.txt` holds one row per identity with the
//! report's tuple `(boundary, root/slot, direction, producer/acceptor,
//! positive fixture, consumer)` plus a PROBE (`path` + `token`) that ties the
//! row to the tree and a `state` (`live` / `retired`). Beside them it holds
//! one evidence row per identity (the test that exercises what replaced it)
//! and the exemption manifest: the named serialization that is not a network
//! exchange (stored and interchange formats, service representations,
//! in-process conversions), claimed hit by hit under a contract.
//!
//! The ratchet:
//!
//! * a `live` row whose probe token is GONE from its file is STALE, and at
//!   release no row is live at all;
//! * a `retired` row whose probe token is BACK is a resurrection — refused;
//!   when the probe file itself is gone, the token must be absent from the
//!   whole product tree;
//! * the recorded counters must EQUAL the counts derived from the live rows;
//! * every named-token hit of the product tree is claimed by exactly one
//!   exemption row with its count; an unclaimed hit, a stale or unused
//!   exemption and a changed count all fail, and `BodyCodec::Named` and
//!   `named_with` cannot be claimed at all;
//! * a register at zero beside an unclaimed hit is VACUOUS and refused;
//! * every evidence and contract oracle names a test that exists.
//!
//! Retired rows are kept forever (they are the tombstone of an identity that
//! must not be reused by a different producer/consumer/fixture tuple).

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use super::surface_scan::{self, Occurrence, Occurrences};

/// Section marker of the recorded counter block.
const COUNTERS_SECTION: &str = "[counters]";
/// Section marker of the identity rows.
const IDENTITIES_SECTION: &str = "[identities]";
/// Section marker of the per-identity evidence.
const EVIDENCE_SECTION: &str = "[evidence]";
/// Section marker of the exemption contracts.
const CONTRACTS_SECTION: &str = "[contracts]";
/// Section marker of the exemption manifest.
const EXEMPTIONS_SECTION: &str = "[exemptions]";
/// Spellings that select or keep a named network form: never exempt.
const NEVER_EXEMPT: &[&str] = &["BodyCodec::Named", "named_with"];

/// Which of the four zero counters an identity feeds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(in crate::wire::tests::wire_dictionary) enum Class {
    Emitter,
    Acceptor,
    Selector,
    Fixture,
}

impl Class {
    /// The four counters, in report order.
    pub(in crate::wire::tests::wire_dictionary) const ALL: [Class; 4] = [
        Class::Emitter,
        Class::Acceptor,
        Class::Selector,
        Class::Fixture,
    ];

    /// Stable data-file spelling.
    pub(in crate::wire::tests::wire_dictionary) const fn tag(self) -> &'static str {
        match self {
            Class::Emitter => "emitter",
            Class::Acceptor => "acceptor",
            Class::Selector => "selector",
            Class::Fixture => "fixture",
        }
    }

    fn parse(text: &str) -> Result<Self, String> {
        Self::ALL
            .into_iter()
            .find(|class| class.tag() == text)
            .ok_or_else(|| {
                format!(
                    "unknown register class `{text}`; expected emitter|acceptor|selector|fixture"
                )
            })
    }
}

/// Whether an identity still exists in the product or is a tombstone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::wire::tests::wire_dictionary) enum State {
    Live,
    Retired,
}

impl State {
    /// Stable data-file spelling.
    pub(in crate::wire::tests::wire_dictionary) const fn tag(self) -> &'static str {
        match self {
            State::Live => "live",
            State::Retired => "retired",
        }
    }

    fn parse(text: &str) -> Result<Self, String> {
        match text {
            "live" => Ok(State::Live),
            "retired" => Ok(State::Retired),
            other => Err(format!(
                "unknown register state `{other}`; expected live|retired"
            )),
        }
    }
}

/// One legacy named-network identity of the removal register.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::wire::tests::wire_dictionary) struct Identity {
    pub(in crate::wire::tests::wire_dictionary) class: Class,
    pub(in crate::wire::tests::wire_dictionary) boundary: String,
    pub(in crate::wire::tests::wire_dictionary) root_slot: String,
    pub(in crate::wire::tests::wire_dictionary) direction: String,
    pub(in crate::wire::tests::wire_dictionary) producer: String,
    pub(in crate::wire::tests::wire_dictionary) acceptor: String,
    pub(in crate::wire::tests::wire_dictionary) fixture: String,
    pub(in crate::wire::tests::wire_dictionary) consumer: String,
    pub(in crate::wire::tests::wire_dictionary) path: String,
    pub(in crate::wire::tests::wire_dictionary) token: String,
    pub(in crate::wire::tests::wire_dictionary) state: State,
}

impl Identity {
    /// The identity tuple of report §4 item 1 without the probe columns,
    /// rendered so two rows cannot claim the same identity.
    fn identity_key(&self) -> String {
        format!(
            "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
            self.class.tag(),
            self.boundary,
            self.root_slot,
            self.direction,
            self.producer,
            self.acceptor,
            self.fixture,
            self.consumer
        )
    }
}

/// A test that proves a claim: `path::name`.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Oracle {
    path: String,
    test: String,
}

impl Oracle {
    fn parse(text: &str, line_number: usize) -> Result<Self, String> {
        match text.split_once("::") {
            Some((path, test)) if !path.is_empty() && !test.is_empty() => Ok(Self {
                path: path.to_string(),
                test: test.to_string(),
            }),
            _ => Err(format!(
                "register line {line_number}: an oracle is path::test, got `{text}`"
            )),
        }
    }

    /// Whether `source` still declares the test.
    fn declared_in(&self, source: &str) -> bool {
        if self.path.ends_with(".rs") {
            source.contains(&format!("fn {}(", self.test))
        } else {
            source.contains(&self.test)
        }
    }
}

/// The oracles of one exemption contract.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Contract {
    positive: Oracle,
    negative: Oracle,
}

/// The claim of one exemption row.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Exemption {
    count: usize,
    contract: String,
}

/// The parsed register.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(in crate::wire::tests::wire_dictionary) struct Register {
    rows: Vec<Identity>,
    counters: BTreeMap<Class, usize>,
    /// `(class, boundary)` of an identity → its evidence.
    evidence: BTreeMap<(String, String), Oracle>,
    contracts: BTreeMap<String, Contract>,
    exemptions: BTreeMap<Occurrence, Exemption>,
}

/// What a successful [`check`] reports.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::wire::tests::wire_dictionary) struct Summary {
    pub(in crate::wire::tests::wire_dictionary) counts: BTreeMap<Class, usize>,
    pub(in crate::wire::tests::wire_dictionary) retired: usize,
    pub(in crate::wire::tests::wire_dictionary) surface_hits: usize,
    pub(in crate::wire::tests::wire_dictionary) unclaimed_hits: usize,
}

impl Register {
    /// The identity rows, in data-file order.
    pub(in crate::wire::tests::wire_dictionary) fn rows(&self) -> &[Identity] {
        &self.rows
    }

    /// The counters recorded in `[counters]`.
    pub(in crate::wire::tests::wire_dictionary) fn recorded_counters(
        &self,
    ) -> &BTreeMap<Class, usize> {
        &self.counters
    }

    /// The four counters derived from the LIVE rows.
    pub(in crate::wire::tests::wire_dictionary) fn counts(&self) -> BTreeMap<Class, usize> {
        let mut counts = BTreeMap::<Class, usize>::new();
        for class in Class::ALL {
            counts.insert(class, 0);
        }
        for row in &self.rows {
            if row.state == State::Live {
                *counts.entry(row.class).or_insert(0) += 1;
            }
        }
        counts
    }

    /// The distinct probe files the register pins.
    pub(in crate::wire::tests::wire_dictionary) fn probe_paths(&self) -> BTreeSet<String> {
        self.rows.iter().map(|row| row.path.clone()).collect()
    }

    /// Identities that are gone from the product and must never return.
    pub(in crate::wire::tests::wire_dictionary) fn retired(&self) -> Vec<&Identity> {
        self.rows
            .iter()
            .filter(|row| row.state == State::Retired)
            .collect()
    }

    /// Rule 1: the recorded counters must equal the counts the rows derive.
    ///
    /// Equality (not "at most") is deliberate: it forces every wave to lower
    /// the recorded number in the same change that retires a row, so a
    /// removal can never silently pay for an addition.
    pub(in crate::wire::tests::wire_dictionary) fn validate_counters(&self) -> Result<(), String> {
        let derived = self.counts();
        let mut mismatches = Vec::new();
        for class in Class::ALL {
            let live = derived.get(&class).copied().unwrap_or(0);
            let recorded = self.counters.get(&class).copied().unwrap_or(0);
            if live != recorded {
                mismatches.push(format!(
                    "{}: {} live row(s), {} recorded",
                    class.tag(),
                    live,
                    recorded
                ));
            }
        }
        if mismatches.is_empty() {
            return Ok(());
        }
        Err(format!(
            "register counters drifted (a retired identity cannot buy a new one): {}",
            mismatches.join("; ")
        ))
    }

    /// Rule 2: every probe resolves, and no retired probe comes back.
    pub(in crate::wire::tests::wire_dictionary) fn validate_probes(
        &self,
        sources: &BTreeMap<String, String>,
    ) -> Result<(), String> {
        let mut failures = Vec::new();
        for row in &self.rows {
            let Some(text) = sources.get(&row.path) else {
                failures.push(format!(
                    "{} `{}` pins unreadable probe file `{}`",
                    row.class.tag(),
                    row.boundary,
                    row.path
                ));
                continue;
            };
            let present = text.contains(&row.token);
            match (row.state, present) {
                (State::Live, false) => failures.push(format!(
                    "{} {} `{}` lost its evidence `{}` in `{}`; retire the row in the wave that removes it",
                    row.state.tag(),
                    row.class.tag(),
                    row.boundary,
                    row.token,
                    row.path
                )),
                (State::Retired, true) => failures.push(format!(
                    "{} {} `{}` reappeared as `{}` in `{}`; a removed identity cannot come back",
                    row.state.tag(),
                    row.class.tag(),
                    row.boundary,
                    row.token,
                    row.path
                )),
                _ => {}
            }
            // A remembered fixture path is only a fixture while the symbol it
            // names is still in that very file: this is what makes a
            // constant-count fixture-path swap fail instead of pass.
            if row.class == Class::Fixture && row.fixture != "-" && !text.contains(&row.fixture) {
                failures.push(format!(
                    "fixture `{}` is not spelled in its own file `{}`; a swapped fixture path is a different identity",
                    row.fixture, row.path
                ));
            }
        }
        if failures.is_empty() {
            return Ok(());
        }
        Err(failures.join("\n"))
    }

    /// Rule 3: a probe file that is gone proves nothing by itself, so the
    /// token of such a row must be absent from every product source.
    pub(in crate::wire::tests::wire_dictionary) fn validate_removed_probes(
        &self,
        removed: &BTreeSet<String>,
        product: &[(String, String)],
    ) -> Result<(), String> {
        let mut failures = Vec::new();
        for row in self.rows.iter().filter(|row| removed.contains(&row.path)) {
            for (relative, text) in product {
                if text.contains(&row.token) {
                    failures.push(format!(
                        "{} `{}`: `{}` is gone, but `{}` reappeared in `crates/{relative}`",
                        row.class.tag(),
                        row.boundary,
                        row.path,
                        row.token
                    ));
                }
            }
        }
        if failures.is_empty() {
            return Ok(());
        }
        Err(failures.join("\n"))
    }

    /// Rule 4: every hit is claimed exactly; returns the unclaimed hit count,
    /// which is zero whenever this succeeds.
    pub(in crate::wire::tests::wire_dictionary) fn validate_exemptions(
        &self,
        observed: &Occurrences,
    ) -> Result<usize, String> {
        let mut failures = Vec::new();
        for (at, found) in observed {
            match self.exemptions.get(at) {
                None => failures.push(format!(
                    "`{}` x `{}` in `{}`: {found} unclaimed hit(s) on `{}`; the named surface may not grow",
                    at.path, at.token, at.symbol, at.line
                )),
                Some(claim) if claim.count != *found => failures.push(format!(
                    "`{}` x `{}` in `{}`: {found} hit(s), {} claimed on `{}`",
                    at.path, at.token, at.symbol, claim.count, at.line
                )),
                Some(_) => {}
            }
        }
        for at in self.exemptions.keys() {
            if !observed.contains_key(at) {
                failures.push(format!(
                    "stale exemption: `{}` x `{}` in `{}` no longer has `{}`",
                    at.path, at.token, at.symbol, at.line
                ));
            }
        }
        for name in self.contracts.keys() {
            if !self
                .exemptions
                .values()
                .any(|claim| &claim.contract == name)
            {
                failures.push(format!("unused contract `{name}`"));
            }
        }
        if failures.is_empty() {
            return Ok(0);
        }
        Err(failures.join("\n"))
    }

    /// Rule 5: the release state has no live identity.
    pub(in crate::wire::tests::wire_dictionary) fn validate_release_zero(
        &self,
    ) -> Result<(), String> {
        let live = self
            .rows
            .iter()
            .filter(|row| row.state == State::Live)
            .map(|row| format!("{} `{}`", row.class.tag(), row.boundary))
            .collect::<Vec<_>>();
        if live.is_empty() {
            return Ok(());
        }
        Err(format!("live legacy identities: {}", live.join(", ")))
    }

    /// Rule 6: every identity has evidence, and every oracle names a test that
    /// is still declared. `sources` maps an oracle path to its text.
    pub(in crate::wire::tests::wire_dictionary) fn validate_oracles(
        &self,
        sources: &BTreeMap<String, String>,
    ) -> Result<(), String> {
        let mut failures = Vec::new();
        let identities = self
            .rows
            .iter()
            .map(|row| (row.class.tag().to_string(), row.boundary.clone()))
            .collect::<BTreeSet<_>>();
        if identities.len() != self.rows.len() {
            failures.push("two identities share a class and a boundary".to_string());
        }
        for (class, boundary) in &identities {
            if !self
                .evidence
                .contains_key(&(class.clone(), boundary.clone()))
            {
                failures.push(format!("{class} `{boundary}` has no evidence"));
            }
        }
        for (class, boundary) in self.evidence.keys() {
            if !identities.contains(&(class.clone(), boundary.clone())) {
                failures.push(format!("evidence for unknown {class} `{boundary}`"));
            }
        }
        for oracle in self.oracles() {
            if !sources
                .get(&oracle.path)
                .is_some_and(|source| oracle.declared_in(source))
            {
                failures.push(format!(
                    "oracle `{}::{}` is not declared",
                    oracle.path, oracle.test
                ));
            }
        }
        if failures.is_empty() {
            return Ok(());
        }
        Err(failures.join("\n"))
    }

    fn oracles(&self) -> impl Iterator<Item = &Oracle> {
        self.evidence.values().chain(
            self.contracts
                .values()
                .flat_map(|contract| [&contract.positive, &contract.negative]),
        )
    }

    /// The files the oracles live in.
    pub(in crate::wire::tests::wire_dictionary) fn oracle_paths(&self) -> BTreeSet<String> {
        self.oracles().map(|oracle| oracle.path.clone()).collect()
    }

    /// Rule 7: a four-zero register beside an unclaimed hit is a vacuous zero,
    /// not a finished migration.
    pub(in crate::wire::tests::wire_dictionary) fn validate_zero(
        &self,
        unclaimed_hits: usize,
    ) -> Result<(), String> {
        let live = self.counts().values().sum::<usize>();
        if live == 0 && unclaimed_hits > 0 {
            return Err(format!(
                "the register reports all four counters at zero while the mechanical scan still \
                 finds {unclaimed_hits} unclaimed named-writer hit(s); the zero is vacuous"
            ));
        }
        Ok(())
    }
}

/// Parse the register data file.
pub(in crate::wire::tests::wire_dictionary) fn parse_register(
    text: &str,
) -> Result<Register, String> {
    let mut register = Register::default();
    let mut section = "";
    let mut previous_row = String::new();
    let mut previous_contract = String::new();
    let mut previous_claim: Option<Occurrence> = None;
    for (line_index, raw) in text.lines().enumerate() {
        let line = raw.trim_end_matches('\r');
        let trimmed = line.trim();
        let line_number = line_index + 1;
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        match trimmed {
            COUNTERS_SECTION | IDENTITIES_SECTION | EVIDENCE_SECTION | CONTRACTS_SECTION
            | EXEMPTIONS_SECTION => {
                section = trimmed;
                previous_row.clear();
                continue;
            }
            _ => {}
        }
        match section {
            COUNTERS_SECTION => {
                let columns = line.split('\t').collect::<Vec<_>>();
                if columns.len() != 2 {
                    return Err(format!(
                        "register line {line_number}: a counter row is class<TAB>count"
                    ));
                }
                let class = Class::parse(columns[0])?;
                let value = columns[1]
                    .parse::<usize>()
                    .map_err(|error| format!("register line {line_number}: bad counter {error}"))?;
                if register.counters.insert(class, value).is_some() {
                    return Err(format!(
                        "register line {line_number}: duplicate {} counter",
                        class.tag()
                    ));
                }
            }
            IDENTITIES_SECTION => {
                let row = parse_identity(line, line_number)?;
                if !previous_row.is_empty() && previous_row.as_str() >= line {
                    return Err(format!(
                        "register line {line_number}: identity rows must be sorted and unique; `{line}` follows `{previous_row}`"
                    ));
                }
                previous_row = line.to_string();
                register.rows.push(row);
            }
            EVIDENCE_SECTION => {
                let columns = line.split('\t').collect::<Vec<_>>();
                if columns.len() != 3 {
                    return Err(format!(
                        "register line {line_number}: an evidence row is class<TAB>boundary<TAB>path::test"
                    ));
                }
                Class::parse(columns[0])?;
                let key = (columns[0].to_string(), columns[1].to_string());
                let oracle = Oracle::parse(columns[2], line_number)?;
                if register.evidence.insert(key, oracle).is_some() {
                    return Err(format!("register line {line_number}: duplicate evidence"));
                }
            }
            CONTRACTS_SECTION => {
                let columns = line.split('\t').collect::<Vec<_>>();
                if columns.len() != 5 || columns.iter().any(|column| column.is_empty()) {
                    return Err(format!(
                        "register line {line_number}: a contract row is \
                         id<TAB>owner<TAB>authority<TAB>positive<TAB>negative"
                    ));
                }
                if !previous_contract.is_empty() && previous_contract.as_str() >= columns[0] {
                    return Err(format!(
                        "register line {line_number}: contracts must be sorted and unique"
                    ));
                }
                previous_contract = columns[0].to_string();
                register.contracts.insert(
                    columns[0].to_string(),
                    Contract {
                        positive: Oracle::parse(columns[3], line_number)?,
                        negative: Oracle::parse(columns[4], line_number)?,
                    },
                );
            }
            EXEMPTIONS_SECTION => {
                let columns = line.splitn(6, '\t').collect::<Vec<_>>();
                if columns.len() != 6 {
                    return Err(format!(
                        "register line {line_number}: an exemption row is \
                         path<TAB>symbol<TAB>token<TAB>count<TAB>contract<TAB>line"
                    ));
                }
                let token = columns[2];
                if !surface_scan::NAMED_TOKENS.contains(&token) || NEVER_EXEMPT.contains(&token) {
                    return Err(format!(
                        "register line {line_number}: `{token}` cannot be exempted"
                    ));
                }
                let count = columns[3].parse::<usize>().map_err(|error| {
                    format!("register line {line_number}: bad exemption count {error}")
                })?;
                if count == 0 {
                    return Err(format!(
                        "register line {line_number}: a zero-hit exemption claims nothing"
                    ));
                }
                if !register.contracts.contains_key(columns[4]) {
                    return Err(format!(
                        "register line {line_number}: unknown contract `{}`",
                        columns[4]
                    ));
                }
                let at = Occurrence {
                    path: columns[0].to_string(),
                    symbol: columns[1].to_string(),
                    token: token.to_string(),
                    line: columns[5].to_string(),
                };
                if previous_claim.as_ref().is_some_and(|last| last >= &at) {
                    return Err(format!(
                        "register line {line_number}: exemptions must be sorted and unique"
                    ));
                }
                previous_claim = Some(at.clone());
                register.exemptions.insert(
                    at,
                    Exemption {
                        count,
                        contract: columns[4].to_string(),
                    },
                );
            }
            _ => {
                return Err(format!(
                    "register line {line_number}: content outside a register section"
                ))
            }
        }
    }
    if register.counters.len() != Class::ALL.len() {
        return Err(format!(
            "[counters] must record all four counters ({} recorded)",
            register.counters.len()
        ));
    }
    if register.rows.is_empty() {
        return Err(
            "[identities] is empty; the register must list every legacy identity".to_string(),
        );
    }
    let mut keys = BTreeSet::new();
    for row in &register.rows {
        if !keys.insert(row.identity_key()) {
            return Err(format!(
                "duplicate identity `{}` / `{}` / `{}`",
                row.class.tag(),
                row.boundary,
                row.path
            ));
        }
    }
    Ok(register)
}

fn parse_identity(line: &str, line_number: usize) -> Result<Identity, String> {
    let columns = line.split('\t').collect::<Vec<_>>();
    if columns.len() != 11 {
        return Err(format!(
            "register line {line_number}: an identity row has 11 columns \
             (class, boundary, root_slot, direction, producer, acceptor, fixture, consumer, path, token, state), got {}",
            columns.len()
        ));
    }
    for column in &columns {
        if column.is_empty() || column.trim() != *column {
            return Err(format!(
                "register line {line_number}: an identity column is empty or padded"
            ));
        }
    }
    let path = columns[8];
    if path.starts_with('/') || path.starts_with("./") || path.contains(':') || path.contains('\\')
    {
        return Err(format!(
            "register line {line_number}: probe path `{path}` must be repository-relative with forward slashes"
        ));
    }
    Ok(Identity {
        class: Class::parse(columns[0])?,
        boundary: columns[1].to_string(),
        root_slot: columns[2].to_string(),
        direction: columns[3].to_string(),
        producer: columns[4].to_string(),
        acceptor: columns[5].to_string(),
        fixture: columns[6].to_string(),
        consumer: columns[7].to_string(),
        path: path.to_string(),
        token: columns[9].to_string(),
        state: State::parse(columns[10])?,
    })
}

/// Parse the register, resolve every probe and apply every ratchet rule.
pub(in crate::wire::tests::wire_dictionary) fn check(
    root: &Path,
    text: &str,
) -> Result<Summary, String> {
    let register = parse_register(text)?;
    register.validate_counters()?;
    register.validate_release_zero()?;
    let probe_paths = register.probe_paths();
    let sources = surface_scan::read_sources(root, &probe_paths)?;
    register.validate_probes(&sources)?;
    let product = surface_scan::product_sources(root)?;
    let removed: BTreeSet<String> = probe_paths
        .into_iter()
        .filter(|path| !root.join(path).exists())
        .collect();
    register.validate_removed_probes(&removed, &product)?;
    let observed = surface_scan::occurrences(&product);
    let unclaimed_hits = register.validate_exemptions(&observed)?;
    register.validate_zero(unclaimed_hits)?;
    register.validate_oracles(&surface_scan::read_sources(root, &register.oracle_paths())?)?;
    Ok(Summary {
        counts: register.counts(),
        retired: register.retired().len(),
        surface_hits: observed.values().sum(),
        unclaimed_hits,
    })
}
