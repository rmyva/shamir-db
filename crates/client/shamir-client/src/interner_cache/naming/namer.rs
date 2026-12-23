//! Names a reply: ids to field names, output slots to labels, at every
//! nesting depth. An id the cache does not know leads to one refresh of its
//! repository and then a typed error, never to a number. A reply is named only
//! by the dictionary incarnation its ids belong to.

use std::cell::RefCell;
use std::collections::BTreeMap;

use shamir_collections::{TFxMap, TFxSet, TMap};
use shamir_query_types::read::query_result::{QueryResultValue, QueryResultValueKind};
use shamir_query_types::read::{OpSlot, QueryRecord, QueryResult, ScopeTable};
use shamir_query_types::write::DVal;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::QueryValue;

use super::plan::{Absent, LabelSpec, NamePlan, SlotPlan};
use super::repo_names::RepoNames;
use super::rows::{deintern_id_bytes_row, dval_map, dval_to_value, name_admin, RowDeintern};
use crate::error::ClientError;
use crate::interner_cache::ops::Fenced;
use crate::Client;

/// Bound on the unknown ids collected from one reply before the refresh.
const MAX_COLLECTED_UNKNOWN_IDS: usize = 8;

/// Dictionary incarnations, by repository, that the ids of a reply belong to.
pub(crate) type Pins = Vec<(String, [u8; 16])>;

/// The pins of a request's scope table.
pub(crate) fn pins_of(scopes: &[ScopeTable]) -> Pins {
    scopes
        .iter()
        .filter_map(|scope| {
            let incarnation = <[u8; 16]>::try_from(scope.incarnation.as_slice()).ok()?;
            Some((scope.repo.clone(), incarnation))
        })
        .collect()
}

/// Naming of one read: a cursor's pages or a point read.
pub(crate) struct ReadNaming {
    pub(crate) plan: SlotPlan,
    pub(crate) absent: Absent,
    pub(crate) pinned: Pins,
}

/// What one naming pass reads and the ids it could not spell.
pub(crate) struct Naming<'a> {
    repos: TFxMap<String, RepoNames>,
    absent: &'a Absent,
    scope_repos: &'a [String],
    missing: RefCell<Vec<(String, u64)>>,
}

impl Naming<'_> {
    fn spell(&self, repo: &str, scope: Option<u64>, id: u64) -> Option<String> {
        let repo = scope
            .and_then(|slot| self.scope_repos.get(usize::try_from(slot).ok()?))
            .map_or(repo, String::as_str);
        let name = self
            .repos
            .get(repo)
            .and_then(|names| names.name_of(id))
            .or_else(|| self.absent.get(&id).cloned());
        if name.is_none() {
            let mut missing = self.missing.borrow_mut();
            if missing.len() < MAX_COLLECTED_UNKNOWN_IDS
                && !missing.iter().any(|(r, i)| r == repo && *i == id)
            {
                missing.push((repo.to_owned(), id));
            }
        }
        name
    }

    fn labels(
        &self,
        repo: &str,
        specs: &[(u64, LabelSpec)],
    ) -> Result<TFxMap<u64, String>, ClientError> {
        let mut out = TFxMap::default();
        let mut seen = TFxSet::default();
        for (slot, spec) in specs {
            // An unspelled path is collected; the next pass labels it.
            let Ok(label) = spec.resolve(&|id| self.spell(repo, None, id)) else {
                continue;
            };
            if !seen.insert(label.clone()) {
                return Err(ClientError::Protocol(format!(
                    "select: duplicate output label {label:?} (give one an alias)"
                )));
            }
            out.insert(*slot, label);
        }
        Ok(out)
    }

    /// Refuse two output columns that would share a name.
    pub(crate) fn check_labels(&self, plan: &NamePlan) -> Result<(), ClientError> {
        for slot in plan.slots.values() {
            match slot {
                SlotPlan::Read { repo, labels } => {
                    self.labels(repo, labels)?;
                }
                SlotPlan::Batch(inner) | SlotPlan::ForEach(inner) => self.check_labels(inner)?,
                _ => {}
            }
        }
        Ok(())
    }

    pub(crate) fn results(
        &self,
        plan: &NamePlan,
        results: &TMap<OpSlot, QueryResult>,
    ) -> Result<TMap<OpSlot, QueryResult>, ClientError> {
        let mut out = shamir_collections::new_map();
        for (slot, result) in results {
            let named = match plan.slots.get(&slot.0) {
                Some(slot_plan) => self.result(*slot, slot_plan, result)?,
                None => result.clone(),
            };
            out.insert(*slot, named);
        }
        Ok(out)
    }

    fn body(
        &self,
        plan: &NamePlan,
        results: &BTreeMap<OpSlot, QueryResult>,
    ) -> Result<BTreeMap<OpSlot, QueryResult>, ClientError> {
        let mut out = BTreeMap::new();
        for (slot, result) in results {
            let slot_plan = plan.slots.get(&slot.0).ok_or_else(|| {
                ClientError::Protocol(format!("nested reply carries unknown op slot {}", slot.0))
            })?;
            out.insert(*slot, self.result(*slot, slot_plan, result)?);
        }
        Ok(out)
    }

    pub(crate) fn result(
        &self,
        slot: OpSlot,
        plan: &SlotPlan,
        result: &QueryResult,
    ) -> Result<QueryResult, ClientError> {
        let mut out = result.clone();
        let resolve = |value: QueryResultValue, kind: QueryResultValueKind| {
            value.resolve(kind).map_err(|error| {
                ClientError::Protocol(format!("reply value of op slot {}: {error}", slot.0))
            })
        };
        match plan {
            SlotPlan::Read { repo, labels } => {
                let labels = if out
                    .records
                    .iter()
                    .any(|r| matches!(r, QueryRecord::Projection(..)))
                {
                    self.labels(repo, labels)?
                } else {
                    TFxMap::default()
                };
                self.records(repo, &labels, &mut out.records)?;
            }
            SlotPlan::Rows { repo } => {
                self.records(repo, &TFxMap::default(), &mut out.records)?;
            }
            SlotPlan::Call { repo } => {
                self.records(repo, &TFxMap::default(), &mut out.records)?;
                // The return value has no named wire form: it arrives as the
                // alias's row.
                if let Some(value) = out.value.take() {
                    let QueryResultValue::Call(value) = resolve(value, QueryResultValueKind::Call)?
                    else {
                        return Err(ClientError::Protocol("expected a call value".into()));
                    };
                    let lookup = |scope, id| self.spell(repo, scope, id);
                    if let Ok(value) = dval_to_value(&value, &lookup) {
                        out.records.push(QueryRecord::Direct(value));
                    }
                }
            }
            SlotPlan::Batch(inner) => {
                if let Some(value) = out.value.take() {
                    let QueryResultValue::SubBatch(children) =
                        resolve(value, QueryResultValueKind::SubBatch)?
                    else {
                        return Err(ClientError::Protocol("expected a sub-batch value".into()));
                    };
                    out.value = Some(QueryResultValue::SubBatch(self.body(inner, &children)?));
                }
            }
            SlotPlan::ForEach(inner) => {
                if let Some(value) = out.value.take() {
                    let QueryResultValue::Loop(iterations) =
                        resolve(value, QueryResultValueKind::Loop)?
                    else {
                        return Err(ClientError::Protocol("expected a loop value".into()));
                    };
                    let named = iterations
                        .iter()
                        .map(|children| self.body(inner, children))
                        .collect::<Result<Vec<_>, _>>()?;
                    out.value = Some(QueryResultValue::Loop(named));
                }
            }
            SlotPlan::Admin(key) => name_admin(key, &mut out.records)?,
            SlotPlan::Subscribe(_) | SlotPlan::Opaque => {}
        }
        Ok(out)
    }

    fn records(
        &self,
        repo: &str,
        labels: &TFxMap<u64, String>,
        records: &mut [QueryRecord],
    ) -> Result<(), ClientError> {
        for record in records {
            if let Some(named) = self.record(repo, labels, record)? {
                *record = QueryRecord::Direct(named);
            }
        }
        Ok(())
    }

    /// The name-keyed form of one row; `None` leaves the record as it is
    /// (already named, a typed reply, or an id still to be refreshed).
    fn record(
        &self,
        repo: &str,
        labels: &TFxMap<u64, String>,
        record: &QueryRecord,
    ) -> Result<Option<QueryValue>, ClientError> {
        let lookup = |scope, id| self.spell(repo, scope, id);
        Ok(match record {
            QueryRecord::Full(DVal::Map(fields), id) => dval_map(fields, &lookup)
                .ok()
                .map(|fields| QueryValue::Map(with_id(*id, fields))),
            QueryRecord::Projection(slots, id) => {
                let mut columns = shamir_collections::new_map();
                for (slot, value) in slots {
                    let Some(label) = labels.get(&slot.0) else {
                        if self.missing.borrow().is_empty() {
                            return Err(ClientError::Protocol(format!(
                                "reply carries the unknown output slot {}",
                                slot.0
                            )));
                        }
                        return Ok(None);
                    };
                    let Ok(value) = dval_to_value(value, &lookup) else {
                        return Ok(None);
                    };
                    columns.insert(label.clone(), value);
                }
                Some(QueryValue::Map(with_id(*id, columns)))
            }
            QueryRecord::Full(value, _) | QueryRecord::Result(value, _) => {
                dval_to_value(value, &lookup).ok()
            }
            QueryRecord::IdBytes(bytes) => self.storage_row(repo, bytes.as_ref())?,
            QueryRecord::Direct(_) | QueryRecord::Inserted(_) | QueryRecord::TypedReply(_) => None,
        })
    }

    pub(crate) fn storage_row(
        &self,
        repo: &str,
        bytes: &[u8],
    ) -> Result<Option<QueryValue>, ClientError> {
        match deintern_id_bytes_row(bytes, &|id| self.spell(repo, None, id))? {
            RowDeintern::Resolved(value) => Ok(Some(value)),
            // `spell` has recorded it.
            RowDeintern::Missing => Ok(None),
        }
    }

    pub(crate) fn value(&self, repo: &str, value: &DVal) -> Option<QueryValue> {
        dval_to_value(value, &|scope, id| self.spell(repo, scope, id)).ok()
    }
}

/// The reply's ids belong to a dictionary the client no longer holds.
fn replaced(db: &str, repo: &str) -> ClientError {
    ClientError::Protocol(format!(
        "de-intern: repo '{repo}' (db={db}) was replaced; the reply belongs to the replaced dictionary"
    ))
}

/// Row maps carry their record id as `_id`; a field of that name wins.
fn with_id(id: Option<RecordId>, fields: TMap<String, QueryValue>) -> TMap<String, QueryValue> {
    let Some(id) = id else {
        return fields;
    };
    let mut out = shamir_collections::new_map();
    out.insert("_id".to_owned(), QueryValue::Str(id.to_string()));
    out.extend(fields);
    out
}

impl Client {
    /// Run `convert` against the cached dictionaries of `repos`; ids it could
    /// not spell refresh their repository once and convert again. `pinned` are
    /// the incarnations the request declared; a repository it declared none for
    /// is held to the one cached now.
    pub(crate) async fn name_with<T>(
        &self,
        db: &str,
        repos: &[String],
        scope_repos: &[String],
        absent: &Absent,
        pinned: &[(String, [u8; 16])],
        convert: impl Fn(&Naming<'_>) -> Result<T, ClientError>,
    ) -> Result<T, ClientError> {
        let mut pins: Pins = Vec::new();
        for repo in repos.iter().chain(scope_repos) {
            let declared = pinned.iter().find(|(name, _)| name == repo);
            let incarnation = declared
                .map(|(_, incarnation)| *incarnation)
                .or_else(|| self.dictionary_cache().incarnation_of(db, repo));
            if let Some(incarnation) = incarnation {
                pins.push((repo.clone(), incarnation));
            }
        }
        let mut refreshed = false;
        loop {
            let (value, missing) = {
                let naming = self.naming(db, repos, scope_repos, absent);
                let value = convert(&naming);
                (value, naming.missing.into_inner())
            };
            // Checked after the pass: names of another incarnation are dropped.
            self.require_pinned(db, &pins)?;
            let Some((repo, id)) = missing.first() else {
                return value;
            };
            if refreshed {
                return Err(ClientError::Protocol(format!(
                    "de-intern: field id {id} is not in the dictionary of repo '{repo}' after one refresh (db={db})"
                )));
            }
            let mut stale: Vec<&str> = missing.iter().map(|(repo, _)| repo.as_str()).collect();
            stale.sort_unstable();
            stale.dedup();
            for repo in stale {
                if let Fenced::Moved(_) = self.refresh_once(db, repo).await? {
                    if pins.iter().any(|(name, _)| name == repo) {
                        return Err(replaced(db, repo));
                    }
                    self.forget_dictionary(db, repo);
                    self.dump_repo(db, repo).await?;
                }
            }
            refreshed = true;
        }
    }

    /// Fail if a pinned repository's cached dictionary is another one. None
    /// cached proves nothing: a missing name then dumps and checks again.
    fn require_pinned(&self, db: &str, pins: &[(String, [u8; 16])]) -> Result<(), ClientError> {
        for (repo, pinned) in pins {
            let cached = self.dictionary_cache().incarnation_of(db, repo);
            if cached.is_some_and(|cached| cached != *pinned) {
                return Err(replaced(db, repo));
            }
        }
        Ok(())
    }

    pub(crate) fn naming<'a>(
        &self,
        db: &str,
        repos: &[String],
        scope_repos: &'a [String],
        absent: &'a Absent,
    ) -> Naming<'a> {
        Naming {
            repos: repos
                .iter()
                .chain(scope_repos)
                .map(|repo| (repo.clone(), RepoNames::of(self, db, repo)))
                .collect(),
            absent,
            scope_repos,
            missing: RefCell::new(Vec::new()),
        }
    }

    /// Name the rows of one page of a read.
    pub(crate) async fn name_page(
        &self,
        db: &str,
        naming: &ReadNaming,
        page: &QueryResult,
    ) -> Result<QueryResult, ClientError> {
        let mut repos = TFxSet::default();
        naming.plan.collect_repos(&mut repos);
        let repos: Vec<String> = repos.into_iter().collect();
        self.name_with(db, &repos, &[], &naming.absent, &naming.pinned, |pass| {
            pass.result(OpSlot(0), &naming.plan, page)
        })
        .await
    }

    /// Name one id-keyed storage record of `(db, repo)`: the `value` bytes of
    /// a `changes_since` event or a replication record.
    ///
    /// `dictionary` is the incarnation the record was written under: a
    /// replication event's `dictionary`, or what
    /// [`Client::changes_since_with_dictionary`] returned. The record is named
    /// by that dictionary only, and a repository replaced since is an error.
    /// `None` (a server that sends none) names it by the cached dictionary.
    pub async fn name_record(
        &self,
        db: &str,
        repo: &str,
        dictionary: Option<[u8; 16]>,
        bytes: &[u8],
    ) -> Result<QueryValue, ClientError> {
        let repos = [repo.to_owned()];
        let absent = Absent::default();
        let mut pinned = Pins::new();
        if let Some(dictionary) = dictionary {
            if self.dictionary_cache().incarnation_of(db, repo) != Some(dictionary) {
                // Ours is older or newer than the record's: fetch the live one.
                self.forget_dictionary(db, repo);
                self.dump_repo(db, repo).await?;
                if self.dictionary_cache().incarnation_of(db, repo) != Some(dictionary) {
                    return Err(replaced(db, repo));
                }
            }
            pinned.push((repo.to_owned(), dictionary));
        }
        let named = self
            .name_with(db, &repos, &[], &absent, &pinned, |naming| {
                naming.storage_row(repo, bytes)
            })
            .await?;
        named.ok_or_else(|| ClientError::Protocol("de-intern: record could not be named".into()))
    }
}
