//! Lane A1 (task #2031, plan §3 row A1): the frozen semantic slot and role
//! manifest of the numeric wire's independent roots.
//!
//! The dictionary snapshot (`docs/guide-docs/client-server-protocol-spec/
//! wire-dictionary.json`) pins DECLARATION ORDER; the production constants
//! pin the tags that deliberately skip a hole (`SUBSCRIBE_GRANT_TAG`,
//! `UNSUBSCRIBE_GRANT_TAG`) and the reply-record ids pin a reserved
//! tombstone. Nothing in the tree froze the ROLE of every slot in one place,
//! so a coordinated edit (snapshot + constants + readers) could renumber the
//! contract and stay green.
//!
//! The data file `slot_manifest.txt` is that frozen table: every id of every
//! independent root with its role name and its disposition (`live`, or
//! `reserved` for the tombstones that exist on purpose — reply-record id 3
//! and the record-only hole 0..=8 of the grant slot). The ids are never
//! invented here: every one of them is recomputed by [`expected_slots`] from
//! production (the scanner's snapshot, `ReplyTypeId`, and the subscription
//! wire constants) and the two must agree as SETS, so a removed root, a
//! removed case, a renumber, or a same-count swap of two role names fails.

use std::collections::{BTreeMap, BTreeSet};

use crate::ops::subscription_wire::{
    KEYS_TAG, REACTIVE_ERROR_TAG, REACTIVE_SUCCESS_TAG, RECORDS_TAG, SUBSCRIBE_GRANT_TAG,
    UNSUBSCRIBE_GRANT_TAG,
};
use crate::read::receipts::ReplyTypeId;
use crate::wire::tests::wire_dictionary::scan::wire_dictionary_scan_tests::Corpus;

/// The closed list of roots the manifest freezes. A new root (or a dropped
/// one) fails [`validate_roots`] until this list is extended deliberately.
pub(in crate::wire::tests::wire_dictionary) const MANIFEST_ROOTS: &[&str] = &[
    "DbRequest",
    "DbResponse",
    "GrantResult",
    "PushKind",
    "ReplyRecord",
    "SubscribeGrant",
    "SubscriptionData",
    "SubscriptionDataOp",
    "SubscriptionKeyRecord",
    "SubscriptionPush",
    "SubscriptionRecord",
    "UnsubscribeGrant",
];

/// Whether a slot carries a live role or is a deliberate tombstone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::wire::tests::wire_dictionary) enum SlotState {
    Live,
    Reserved,
}

impl SlotState {
    /// Stable data-file spelling.
    pub(in crate::wire::tests::wire_dictionary) const fn tag(self) -> &'static str {
        match self {
            SlotState::Live => "live",
            SlotState::Reserved => "reserved",
        }
    }

    fn parse(text: &str) -> Result<Self, String> {
        match text {
            "live" => Ok(SlotState::Live),
            "reserved" => Ok(SlotState::Reserved),
            other => Err(format!(
                "unknown slot state `{other}`; expected live|reserved"
            )),
        }
    }
}

/// One frozen slot: root, numeric id, role name, disposition.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::wire::tests::wire_dictionary) struct Slot {
    pub(in crate::wire::tests::wire_dictionary) root: String,
    pub(in crate::wire::tests::wire_dictionary) id: u32,
    pub(in crate::wire::tests::wire_dictionary) name: String,
    pub(in crate::wire::tests::wire_dictionary) state: SlotState,
}

impl Slot {
    fn new(root: &str, id: u32, name: &str, state: SlotState) -> Self {
        Slot {
            root: root.to_string(),
            id,
            name: name.to_string(),
            state,
        }
    }

    /// Canonical row text, also the identity compared between the file and
    /// production.
    pub(in crate::wire::tests::wire_dictionary) fn render(&self) -> String {
        format!(
            "{}\t{}\t{}\t{}",
            self.root,
            self.id,
            self.name,
            self.state.tag()
        )
    }

    fn order(&self) -> (String, u32) {
        (self.root.clone(), self.id)
    }
}

/// The reply-record ids, in wire order. The list exists so the exhaustive
/// match in [`describe_reply_record`] compiles only while every variant is
/// accounted for: a new `ReplyTypeId` variant breaks the build here.
const REPLY_RECORD_VARIANTS: &[ReplyTypeId] = &[
    ReplyTypeId::ExportStartReceipt,
    ReplyTypeId::ExportStatusReceipt,
    ReplyTypeId::ExportCancelReceipt,
    ReplyTypeId::SeedRepositoryStatusReserved,
    ReplyTypeId::ChangesSinceResponseDeferred,
    ReplyTypeId::SchemaMigrationApplyResultDeferred,
    ReplyTypeId::SchemaMigrationPlanResultDeferred,
    ReplyTypeId::SchemaMigrationStatusResultDeferred,
    ReplyTypeId::SeedRepositoryStatusLive,
    ReplyTypeId::ListIndexes,
    ReplyTypeId::SchemaReceipt,
    ReplyTypeId::DescribeTable,
    ReplyTypeId::DictionaryReceipt,
];

/// Wire id, role name and disposition of one reply-record id.
fn describe_reply_record(id: ReplyTypeId) -> (u32, &'static str, SlotState) {
    let wire = u32::from(id as u8);
    match id {
        ReplyTypeId::ExportStartReceipt => (wire, "ExportStartReceipt", SlotState::Live),
        ReplyTypeId::ExportStatusReceipt => (wire, "ExportStatusReceipt", SlotState::Live),
        ReplyTypeId::ExportCancelReceipt => (wire, "ExportCancelReceipt", SlotState::Live),
        ReplyTypeId::SeedRepositoryStatusReserved => {
            (wire, "SeedRepositoryStatusReserved", SlotState::Reserved)
        }
        ReplyTypeId::ChangesSinceResponseDeferred => {
            (wire, "ChangesSinceResponseDeferred", SlotState::Live)
        }
        ReplyTypeId::SchemaMigrationApplyResultDeferred => {
            (wire, "SchemaMigrationApplyResultDeferred", SlotState::Live)
        }
        ReplyTypeId::SchemaMigrationPlanResultDeferred => {
            (wire, "SchemaMigrationPlanResultDeferred", SlotState::Live)
        }
        ReplyTypeId::SchemaMigrationStatusResultDeferred => {
            (wire, "SchemaMigrationStatusResultDeferred", SlotState::Live)
        }
        ReplyTypeId::SeedRepositoryStatusLive => {
            (wire, "SeedRepositoryStatusLive", SlotState::Live)
        }
        ReplyTypeId::ListIndexes => (wire, "ListIndexes", SlotState::Live),
        ReplyTypeId::SchemaReceipt => (wire, "SchemaReceipt", SlotState::Live),
        ReplyTypeId::DescribeTable => (wire, "DescribeTable", SlotState::Live),
        ReplyTypeId::DictionaryReceipt => (wire, "DictionaryReceipt", SlotState::Live),
    }
}

/// Parse the manifest data file (`root<TAB>id<TAB>name<TAB>state` rows).
pub(in crate::wire::tests::wire_dictionary) fn parse_slot_manifest(
    text: &str,
) -> Result<Vec<Slot>, String> {
    let mut slots: Vec<Slot> = Vec::new();
    for (line_index, raw) in text.lines().enumerate() {
        let line = raw.trim_end_matches('\r');
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let line_number = line_index + 1;
        let columns = line.split('\t').collect::<Vec<_>>();
        if columns.len() != 4 {
            return Err(format!(
                "slot_manifest line {line_number}: expected root<TAB>id<TAB>name<TAB>state"
            ));
        }
        for column in &columns {
            if column.is_empty() || column.trim() != *column {
                return Err(format!(
                    "slot_manifest line {line_number}: a column is empty or padded"
                ));
            }
        }
        if !columns[0].bytes().all(|byte| byte.is_ascii_alphabetic()) {
            return Err(format!(
                "slot_manifest line {line_number}: root `{}` must be an ASCII type name",
                columns[0]
            ));
        }
        if columns[1].len() > 1 && columns[1].starts_with('0') {
            return Err(format!(
                "slot_manifest line {line_number}: id `{}` must be canonical decimal",
                columns[1]
            ));
        }
        let id = columns[1]
            .parse::<u32>()
            .map_err(|error| format!("slot_manifest line {line_number}: bad id {error}"))?;
        let slot = Slot {
            root: columns[0].to_string(),
            id,
            name: columns[2].to_string(),
            state: SlotState::parse(columns[3])?,
        };
        if let Some(previous) = slots.last() {
            if previous.order() >= slot.order() {
                return Err(format!(
                    "slot_manifest line {line_number}: rows must be sorted and unique by (root, id); `{} {}` follows `{} {}`",
                    slot.root, slot.id, previous.root, previous.id
                ));
            }
        }
        slots.push(slot);
    }
    if slots.is_empty() {
        return Err("slot_manifest holds no slots".to_string());
    }
    Ok(slots)
}

/// The closed root set of the manifest.
pub(in crate::wire::tests::wire_dictionary) fn validate_roots(
    slots: &[Slot],
) -> Result<(), String> {
    let present = slots
        .iter()
        .map(|slot| slot.root.as_str())
        .collect::<BTreeSet<_>>();
    let required = MANIFEST_ROOTS.iter().copied().collect::<BTreeSet<_>>();
    if present == required {
        return Ok(());
    }
    Err(format!(
        "slot_manifest roots differ from the closed set: missing {:?}, unexpected {:?}",
        required.difference(&present).collect::<Vec<_>>(),
        present.difference(&required).collect::<Vec<_>>()
    ))
}

/// Every declaration-order root's ids must be exactly `0..=max` — a hole is
/// a slot nobody classified. ReplyRecord is the exception: its explicitly
/// assigned ReplyTypeId tags are sparse, and unassigned numbers are not slots.
pub(in crate::wire::tests::wire_dictionary) fn validate_closure(
    slots: &[Slot],
) -> Result<(), String> {
    let mut by_root: BTreeMap<&str, Vec<u32>> = BTreeMap::new();
    for slot in slots {
        by_root.entry(slot.root.as_str()).or_default().push(slot.id);
    }
    let mut failures = Vec::new();
    for (root, ids) in by_root {
        // ReplyTypeId uses explicitly assigned sparse wire tags; pin the
        // complete authorized set rather than treating unassigned numbers as
        // slots or skipping closure validation.
        if root == "ReplyRecord" {
            let expected = vec![0, 1, 2, 3, 4, 5, 6, 7, 8, 13, 18, 25];
            if ids != expected {
                failures.push(format!(
                    "root `{root}` ids are {ids:?}, expected the authorized sparse set {expected:?}"
                ));
            }
            continue;
        }
        let expected = (0..ids.len() as u32).collect::<Vec<_>>();
        if ids != expected {
            failures.push(format!(
                "root `{root}` ids are {ids:?}, expected the contiguous slab {expected:?}"
            ));
        }
    }
    if failures.is_empty() {
        return Ok(());
    }
    Err(failures.join("\n"))
}

/// The manifest must EQUAL the production-derived slot table, slot for slot.
pub(in crate::wire::tests::wire_dictionary) fn validate_expected(
    slots: &[Slot],
    expected: &[Slot],
) -> Result<(), String> {
    let recorded = slots.iter().map(Slot::render).collect::<BTreeSet<_>>();
    let derived = expected.iter().map(Slot::render).collect::<BTreeSet<_>>();
    let missing = recorded.difference(&derived).collect::<Vec<_>>();
    let unexpected = derived.difference(&recorded).collect::<Vec<_>>();
    if missing.is_empty() && unexpected.is_empty() {
        return Ok(());
    }
    Err(format!(
        "slot_manifest differs from production: manifest-only {:?}, production-only {:?}",
        missing, unexpected
    ))
}

fn scan_variant_names(c: &Corpus, root: &str) -> Result<Vec<String>, String> {
    let entry = c
        .scan
        .get(root)
        .ok_or_else(|| format!("scanned type {root} is missing"))?;
    Ok(entry
        .variants
        .iter()
        .map(|variant| variant.name.clone())
        .collect())
}

fn scan_field_names(c: &Corpus, root: &str) -> Result<Vec<String>, String> {
    let entry = c
        .scan
        .get(root)
        .ok_or_else(|| format!("scanned type {root} is missing"))?;
    Ok(entry
        .fields
        .iter()
        .map(|field| field.name.clone())
        .collect())
}

fn field_slots(c: &Corpus, root: &str, out: &mut Vec<Slot>) -> Result<(), String> {
    for (index, name) in scan_field_names(c, root)?.into_iter().enumerate() {
        out.push(Slot::new(root, index as u32, &name, SlotState::Live));
    }
    Ok(())
}

fn variant_slots(
    c: &Corpus,
    root: &str,
    state: SlotState,
    out: &mut Vec<Slot>,
) -> Result<(), String> {
    for (index, name) in scan_variant_names(c, root)?.into_iter().enumerate() {
        out.push(Slot::new(root, index as u32, &name, state));
    }
    Ok(())
}

fn tagged_slots(root: &str, tagged: &[(u64, &str)], out: &mut Vec<Slot>) -> Result<(), String> {
    for (id, name) in tagged {
        let id = u32::try_from(*id)
            .map_err(|error| format!("root `{root}` tag {id} does not fit a slot id: {error}"))?;
        out.push(Slot::new(root, id, name, SlotState::Live));
    }
    Ok(())
}

/// The production-derived slot table: snapshot declaration order for the two
/// DB roots and the member ids of the push/grant/data roots, `ReplyTypeId`
/// for the reply records and for the record-only hole the grant slot skips,
/// and the subscription wire constants for the grant/data tags.
pub(in crate::wire::tests::wire_dictionary) fn expected_slots(
    c: &Corpus,
) -> Result<Vec<Slot>, String> {
    let mut slots = Vec::new();
    for root in ["DbRequest", "DbResponse"] {
        variant_slots(c, root, SlotState::Live, &mut slots)?;
    }
    for id in REPLY_RECORD_VARIANTS {
        let (wire, name, state) = describe_reply_record(*id);
        slots.push(Slot::new("ReplyRecord", wire, name, state));
        // GrantResult reserves the record-only ids within its 0..=8 slab.
        if wire <= 8 {
            slots.push(Slot::new("GrantResult", wire, name, SlotState::Reserved));
        }
    }
    tagged_slots(
        "GrantResult",
        &[
            (SUBSCRIBE_GRANT_TAG, "Subscribe"),
            (UNSUBSCRIBE_GRANT_TAG, "Unsubscribe"),
        ],
        &mut slots,
    )?;
    let data_variants = scan_variant_names(c, "SubscriptionData")?;
    let data_tags = [
        RECORDS_TAG,
        KEYS_TAG,
        REACTIVE_SUCCESS_TAG,
        REACTIVE_ERROR_TAG,
    ];
    if data_variants.len() != data_tags.len() {
        return Err(format!(
            "SubscriptionData has {} variants but {} pinned data tags",
            data_variants.len(),
            data_tags.len()
        ));
    }
    for (tag, name) in data_tags.iter().zip(data_variants.iter()) {
        tagged_slots("SubscriptionData", &[(*tag, name.as_str())], &mut slots)?;
    }
    variant_slots(c, "PushKind", SlotState::Live, &mut slots)?;
    variant_slots(c, "SubscriptionDataOp", SlotState::Live, &mut slots)?;
    let change_ops = scan_variant_names(c, "ChangeOpKind")?;
    let subscription_ops = scan_variant_names(c, "SubscriptionDataOp")?;
    if change_ops != subscription_ops {
        return Err(format!(
            "SubscriptionDataOp {subscription_ops:?} no longer reuses the ChangeOpKind discriminants {change_ops:?}"
        ));
    }
    for root in [
        "SubscriptionPush",
        "SubscriptionRecord",
        "SubscriptionKeyRecord",
        "SubscribeGrant",
        "UnsubscribeGrant",
    ] {
        field_slots(c, root, &mut slots)?;
    }
    slots.sort_by_key(Slot::order);
    Ok(slots)
}

/// Parse the manifest and validate it against the closed root list and
/// production.
pub(in crate::wire::tests::wire_dictionary) fn check(
    text: &str,
    c: &Corpus,
) -> Result<usize, String> {
    let slots = parse_slot_manifest(text)?;
    validate_roots(&slots)?;
    validate_closure(&slots)?;
    let expected = expected_slots(c)?;
    validate_expected(&slots, &expected)?;
    Ok(slots.len())
}
