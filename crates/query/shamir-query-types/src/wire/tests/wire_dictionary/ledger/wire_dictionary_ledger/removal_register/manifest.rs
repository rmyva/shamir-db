//! Lane A1 (task #2031, plan §3 row A1): the frozen semantic slot and role
//! manifest of the numeric wire's independent roots.
//!
//! The dictionary snapshot (`docs/guide-docs/client-server-protocol-spec/
//! wire-dictionary.json`) pins DECLARATION ORDER; the two DB roots, by
//! contrast, now carry EXPLICIT numeric ids in production (`wire_codec(id =
//! N)` plus `reserved(...)` tombstones, and the `db_response_ids`
//! constants), which this manifest freezes slot by slot; the remaining
//! production constants pin the tags that deliberately skip a hole
//! (`SUBSCRIBE_GRANT_TAG`, `UNSUBSCRIBE_GRANT_TAG`) and the reply-record
//! ids pin a reserved tombstone. Nothing in the tree froze the ROLE of
//! every slot in one place, so a coordinated edit (snapshot + constants +
//! readers) could renumber the contract and stay green.
//!
//! The data file `slot_manifest.txt` is that frozen table: every id of every
//! independent root with its role name and its disposition (`live`, or
//! `reserved` for the tombstones that exist on purpose — reply-record id 3,
//! the record-only hole 0..=8 of the grant slot, and the retired token
//! request/response ids DbRequest 13–16 / DbResponse 7–10). The ids are never
//! invented here: every one of them is recomputed by [`expected_slots`] from
//! production (the scanner's snapshot WITH its explicit `wire_codec` ids and
//! reserved lists, `ReplyTypeId`, and the subscription wire constants) and
//! the two must agree as SETS, so a removed root, a removed case, a renumber,
//! or a same-count swap of two role names fails.

use std::collections::{BTreeMap, BTreeSet};

use crate::ops::subscription_wire::{
    KEYS_TAG, REACTIVE_ERROR_TAG, REACTIVE_SUCCESS_TAG, RECORDS_TAG, SUBSCRIBE_GRANT_TAG,
    UNSUBSCRIBE_GRANT_TAG,
};
use crate::read::receipts::ReplyTypeId;
use crate::wire::preflight::reply::db_response_ids as response_ids;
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
    ReplyTypeId::ListSubscriptions,
    ReplyTypeId::ListPublications,
    ReplyTypeId::ListIndexes,
    ReplyTypeId::TableIndexDdlReceipt,
    ReplyTypeId::RepoReceipt,
    ReplyTypeId::AccessTree,
    ReplyTypeId::FunctionValidatorReceipt,
    ReplyTypeId::SchemaReceipt,
    ReplyTypeId::RetentionReceipt,
    ReplyTypeId::BufferConfig,
    ReplyTypeId::DescribeTable,
    ReplyTypeId::DictionaryReceipt,
    ReplyTypeId::ListDirectory,
    ReplyTypeId::BackupReceipt,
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
        ReplyTypeId::ListSubscriptions => (wire, "ListSubscriptions", SlotState::Live),
        ReplyTypeId::ListPublications => (wire, "ListPublications", SlotState::Live),
        ReplyTypeId::ListIndexes => (wire, "ListIndexes", SlotState::Live),
        ReplyTypeId::TableIndexDdlReceipt => (wire, "TableIndexDdlReceipt", SlotState::Reserved),
        ReplyTypeId::RepoReceipt => (wire, "RepoReceipt", SlotState::Live),
        ReplyTypeId::AccessTree => (wire, "AccessTree", SlotState::Live),
        ReplyTypeId::FunctionValidatorReceipt => {
            (wire, "FunctionValidatorReceipt", SlotState::Live)
        }
        ReplyTypeId::SchemaReceipt => (wire, "SchemaReceipt", SlotState::Live),
        ReplyTypeId::RetentionReceipt => (wire, "RetentionReceipt", SlotState::Reserved),
        ReplyTypeId::BufferConfig => (wire, "BufferConfig", SlotState::Live),
        ReplyTypeId::DescribeTable => (wire, "DescribeTable", SlotState::Live),
        ReplyTypeId::DictionaryReceipt => (wire, "DictionaryReceipt", SlotState::Live),
        ReplyTypeId::ListDirectory => (wire, "ListDirectory", SlotState::Live),
        ReplyTypeId::BackupReceipt => (wire, "BackupReceipt", SlotState::Live),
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

/// Every non-explicit-id root's ids must be exactly `0..=max` — a hole is a
/// slot nobody classified. Two kinds of exceptions exist: ReplyRecord uses
/// explicitly assigned sparse `ReplyTypeId` tags, and the two DB roots are
/// explicit-id roots whose exact id set (live `wire_codec(id = N)` slots
/// plus the `reserved(...)` tombstones) is already validated against
/// production by [`validate_expected`], so deliberate holes are allowed.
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
            let expected = vec![
                0, 1, 2, 3, 4, 5, 6, 7, 8, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 25, 26, 27,
            ];
            if ids != expected {
                failures.push(format!(
                    "root `{root}` ids are {ids:?}, expected the authorized sparse set {expected:?}"
                ));
            }
            continue;
        }
        // DbRequest/DbResponse are explicit-id roots: their reserved and
        // unassigned ids are deliberate holes whose exact set is pinned by
        // the production comparison (validate_expected), not by a slab rule.
        if root == "DbRequest" || root == "DbResponse" {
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

/// The retired token request ids, frozen as tombstones with their old role
/// names. An unknown reserved id is an error, never an invented slot.
fn db_request_reserved_name(id: u32) -> Result<&'static str, String> {
    match id {
        13 => Ok("CreateApiToken"),
        14 => Ok("ListApiTokens"),
        15 => Ok("RevokeApiToken"),
        16 => Ok("RevokeUserTokens"),
        other => Err(format!(
            "DbRequest reserved id {other} has no tombstone role name"
        )),
    }
}

/// Wire id and role name of every retired token response id.
const RESPONSE_RESERVED: &[(u64, &str)] = &[
    (response_ids::RESERVED_API_TOKEN_CREATED, "ApiTokenCreated"),
    (response_ids::RESERVED_API_TOKENS_LISTED, "ApiTokensListed"),
    (response_ids::RESERVED_API_TOKEN_REVOKED, "ApiTokenRevoked"),
    (
        response_ids::RESERVED_API_USER_TOKENS_REVOKED,
        "ApiUserTokensRevoked",
    ),
];

/// The explicit wire id of one `DbResponse` variant, from the production
/// constants. Every scanned variant must map; an unknown name is an error.
fn db_response_id(name: &str) -> Result<u64, String> {
    match name {
        "Pong" => Ok(response_ids::PONG),
        "VisibilityObserved" => Ok(response_ids::VISIBILITY_OBSERVED),
        "AsOfVisibilityTimeout" => Ok(response_ids::AS_OF_VISIBILITY_TIMEOUT),
        "Batch" => Ok(response_ids::BATCH),
        "UserCreated" => Ok(response_ids::USER_CREATED),
        "SuperuserSet" => Ok(response_ids::SUPERUSER_SET),
        "ReplicatorSet" => Ok(response_ids::REPLICATOR_SET),
        "ActivityPage" => Ok(response_ids::ACTIVITY_PAGE),
        "ShapeStatsPage" => Ok(response_ids::SHAPE_STATS_PAGE),
        "ShapeStatsReset" => Ok(response_ids::SHAPE_STATS_RESET),
        "Error" => Ok(response_ids::ERROR),
        "TxOpened" => Ok(response_ids::TX_OPENED),
        "TxBatch" => Ok(response_ids::TX_BATCH),
        "TxCommitted" => Ok(response_ids::TX_COMMITTED),
        "TxRolledBack" => Ok(response_ids::TX_ROLLED_BACK),
        "Repl" => Ok(response_ids::REPL),
        "ChangePasswordChallenge" => Ok(response_ids::CHANGE_PASSWORD_CHALLENGE),
        "ChangePasswordOk" => Ok(response_ids::CHANGE_PASSWORD_OK),
        "CursorPage" => Ok(response_ids::CURSOR_PAGE),
        "CursorClosed" => Ok(response_ids::CURSOR_CLOSED),
        "DdlOpStatus" => Ok(response_ids::DDL_OP_STATUS),
        "CancelOutcome" => Ok(response_ids::CANCEL_OUTCOME),
        "Status" => Ok(response_ids::STATUS),
        "Record" => Ok(response_ids::RECORD),
        "AuthKeysListed" => Ok(response_ids::AUTH_KEYS_LISTED),
        "AuthKeyEnrollmentChallenge" => Ok(response_ids::AUTH_KEY_ENROLLMENT_CHALLENGE),
        "AuthKeyAdded" => Ok(response_ids::AUTH_KEY_ADDED),
        "AuthKeyRevoked" => Ok(response_ids::AUTH_KEY_REVOKED),
        "SessionsEnded" => Ok(response_ids::SESSIONS_ENDED),
        "RestSessionOpened" => Ok(response_ids::REST_SESSION_OPENED),
        "RestNoncesIssued" => Ok(response_ids::REST_NONCES_ISSUED),
        "ReadLog" => Ok(response_ids::READ_LOG),
        "ReadAudit" => Ok(response_ids::READ_AUDIT),
        "ServerMetrics" => Ok(response_ids::SERVER_METRICS),
        other => Err(format!(
            "DbResponse variant `{other}` has no explicit response id"
        )),
    }
}

fn explicit_slot_id(root: &str, variant: &str, id: u64) -> Result<u32, String> {
    u32::try_from(id).map_err(|error| {
        format!("root `{root}` variant {variant} id {id} does not fit a slot id: {error}")
    })
}

/// The DbRequest slots from the scanned explicit `wire_codec(id = N)` ids
/// (a missing or out-of-range id is an error) plus the reserved tombstone
/// ids from the container's `reserved(...)` list.
fn db_request_slots(c: &Corpus, out: &mut Vec<Slot>) -> Result<(), String> {
    let entry = c
        .scan
        .get("DbRequest")
        .ok_or_else(|| "scanned type DbRequest is missing".to_string())?;
    for variant in &entry.variants {
        let id = variant.id.ok_or_else(|| {
            format!(
                "DbRequest variant {} carries no explicit wire_codec id",
                variant.name
            )
        })?;
        let id = explicit_slot_id("DbRequest", &variant.name, id)?;
        out.push(Slot::new("DbRequest", id, &variant.name, SlotState::Live));
    }
    for id in &entry.reserved_ids {
        let id = explicit_slot_id("DbRequest", "<reserved>", *id)?;
        let name = db_request_reserved_name(id)?;
        out.push(Slot::new("DbRequest", id, name, SlotState::Reserved));
    }
    Ok(())
}

/// The DbResponse slots from the production response ids (mapped by variant
/// name; an unknown name is an error) plus the four frozen tombstones.
fn db_response_slots(c: &Corpus, out: &mut Vec<Slot>) -> Result<(), String> {
    let entry = c
        .scan
        .get("DbResponse")
        .ok_or_else(|| "scanned type DbResponse is missing".to_string())?;
    for variant in &entry.variants {
        let id = db_response_id(&variant.name)?;
        let id = explicit_slot_id("DbResponse", &variant.name, id)?;
        out.push(Slot::new("DbResponse", id, &variant.name, SlotState::Live));
    }
    for (id, name) in RESPONSE_RESERVED {
        let id = explicit_slot_id("DbResponse", "<reserved>", *id)?;
        out.push(Slot::new("DbResponse", id, name, SlotState::Reserved));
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

/// The production-derived slot table: EXPLICIT production ids for the two
/// DB roots (the scanned `wire_codec(id = N)` tags, the `reserved(...)`
/// tombstones and the response-id constants), the member ids of the
/// push/grant/data roots, `ReplyTypeId` for the reply records and for the
/// record-only hole the grant slot skips, and the subscription wire
/// constants for the grant/data tags.
pub(in crate::wire::tests::wire_dictionary) fn expected_slots(
    c: &Corpus,
) -> Result<Vec<Slot>, String> {
    let mut slots = Vec::new();
    db_request_slots(c, &mut slots)?;
    db_response_slots(c, &mut slots)?;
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
