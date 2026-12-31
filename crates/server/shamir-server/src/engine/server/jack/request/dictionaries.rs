//! Field names and ids of the repositories a request names, under the rights of
//! its caller: the checks of the operations `interner_dump` and
//! `interner_touch`, and `interner_touch` itself for names nobody has written.

use shamir_db::access::{principal64, Actor};
use shamir_db::ShamirDb;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl::interner_touch;
use shamir_query_named::server::{IdNames, Ids, NameUse, Names, RepoNames, Wanted, WantedIds};
use shamir_query_types::batch::BatchOp;
use shamir_query_types::wire::{DbRequest, WireFaultCode};
use shamir_types::core::bounded_text::log_text;
use shamir_types::core::interner::quota::MAX_REGISTRATION_NAMES_PER_REQUEST;
use shamir_types::core::interner::Interner;

use shamir_connect::server::session::Session;

use super::super::reply::Refusal;
use crate::version::CURRENT_QUERY_LANG_VERSION;

/// Name bytes of one `interner_touch` (`MAX_REGISTRATION_BYTES_PER_REQUEST` in
/// `admin_interner.rs`).
const MAX_TOUCH_BYTES: usize = 60 * 1024;

/// `interner_touch` operations one request may cause: 4,096 new field names.
const MAX_TOUCHES: usize = 16;

/// The dictionaries of one database as the caller may see them.
pub(super) struct Dictionaries<'a> {
    shamir: &'a ShamirDb,
    actor: Actor,
    db: &'a str,
}

/// Names a write needs and nobody has registered in this repository.
pub(super) struct MissingNames {
    repo: String,
    incarnation: [u8; 16],
    names: Vec<String>,
}

/// Why a dictionary was not read.
enum Unread {
    Denied,
    Failed,
}

impl<'a> Dictionaries<'a> {
    pub(super) fn new(shamir: &'a ShamirDb, session: &Session, db: &'a str) -> Self {
        let id = principal64(session.user_id);
        let actor = if session.permissions.is_superuser {
            Actor::Admin(id)
        } else {
            Actor::User(id)
        };
        Self { shamir, actor, db }
    }

    /// The live dictionary of `repo`; `None` for a repository that is not there.
    async fn read<R>(
        &self,
        repo: &str,
        read: impl FnOnce([u8; 16], &Interner) -> R,
    ) -> Result<Option<R>, Unread> {
        self.shamir
            .authorize_dictionary_read(&self.actor, self.db, repo)
            .await
            .map_err(|_| Unread::Denied)?;
        let live = self.shamir.get_db(self.db).and_then(|db| db.get_repo(repo));
        let Some(live) = live else {
            return Ok(None);
        };
        let failed = |error: shamir_db::DbError| {
            tracing::warn!(error = %log_text(&error), "a field dictionary could not be read");
            Unread::Failed
        };
        // Both of the same instance: a repository replaced meanwhile is found
        // by the incarnation the request declares.
        let incarnation = live.dictionary_incarnation().await.map_err(failed)?;
        let manager = live.repo_interner().await.map_err(failed)?;
        let interner = manager.get().await.map_err(failed)?;
        Ok(Some(read(incarnation, interner)))
    }

    /// The ids of the names a request asks for, and what has to be registered.
    /// A repository that is not there is left out: the server judges it.
    pub(super) async fn ids_of(
        &self,
        wanted: &Wanted,
    ) -> Result<(Names, Vec<MissingNames>), Refusal> {
        let mut names = Names::new();
        let mut missing = Vec::new();
        for (repo, fields) in &wanted.repos {
            let look_up = |incarnation: [u8; 16], interner: &Interner| {
                let mut ids = Vec::with_capacity(fields.len());
                let mut unknown = Vec::new();
                for (name, usage) in fields {
                    let issued = interner.get_ind(name).map(|key| key.id());
                    // An id is known to the server once its name is published.
                    match issued.filter(|id| interner.require_issued_id(*id).is_ok()) {
                        Some(id) => ids.push((name.clone(), id)),
                        None if *usage == NameUse::Write => unknown.push(name.clone()),
                        None => {}
                    }
                }
                (RepoNames::new(incarnation, ids), incarnation, unknown)
            };
            match self.read(repo, look_up).await {
                Ok(Some((known, incarnation, unknown))) => {
                    names.insert(repo.clone(), known);
                    if !unknown.is_empty() {
                        missing.push(MissingNames {
                            repo: repo.clone(),
                            incarnation,
                            names: unknown,
                        });
                    }
                }
                Ok(None) => {}
                // Without a name to look up the server gives its own refusal.
                Err(Unread::Denied) if fields.is_empty() => {}
                Err(Unread::Denied) => {
                    return Err(Refusal::not_run(
                        WireFaultCode::AccessDenied,
                        format!("no right to read the field names of repository {repo:?}"),
                    ))
                }
                Err(Unread::Failed) => {
                    return Err(Refusal::not_now(
                        WireFaultCode::Internal,
                        format!("the field names of repository {repo:?} could not be read"),
                    ))
                }
            }
        }
        Ok((names, missing))
    }

    /// The requests that register `missing`, each with at most `per_batch`
    /// operations. Refused as a whole when one repository may not be written, so
    /// that no other gets names for a request that will not run.
    pub(super) async fn registrations(
        &self,
        missing: &[MissingNames],
        per_batch: usize,
    ) -> Result<Vec<DbRequest>, Refusal> {
        for MissingNames { repo, .. } in missing {
            let right = self
                .shamir
                .authorize_dictionary_write(&self.actor, self.db, repo)
                .await;
            if right.is_err() {
                return Err(Refusal::not_run(
                    WireFaultCode::AccessDenied,
                    format!("no right to add field names to repository {repo:?}"),
                ));
            }
        }
        let touches = touches(missing);
        if touches.len() > MAX_TOUCHES {
            let most = MAX_TOUCHES * MAX_REGISTRATION_NAMES_PER_REQUEST;
            return Err(Refusal::not_run(
                WireFaultCode::Validation,
                format!("one request may bring about {most} new field names; write in parts"),
            ));
        }
        let batches = touches.chunks(per_batch.max(1));
        batches.map(|touches| self.registration(touches)).collect()
    }

    fn registration(&self, touches: &[BatchOp]) -> Result<DbRequest, Refusal> {
        let mut batch = Batch::new();
        for (index, touch) in touches.iter().enumerate() {
            batch.op(format!("names{index}"), touch.clone());
        }
        let batch = batch.try_into_request().map_err(|error| {
            tracing::error!(error = %log_text(&error), "the registration of field names could not be built");
            Refusal::not_run(
                WireFaultCode::Internal,
                "field names could not be registered",
            )
        })?;
        Ok(DbRequest::Execute {
            query_version: CURRENT_QUERY_LANG_VERSION,
            db: self.db.to_owned(),
            batch,
        })
    }

    /// The names of the ids in a reply. What cannot be read is left out, and the
    /// reply says so itself.
    pub(super) async fn names_of(&self, wanted: &WantedIds) -> Ids {
        let mut names = Ids::new();
        for (repo, asked) in &wanted.repos {
            let look_up = |incarnation: [u8; 16], interner: &Interner| {
                let known = asked.ids.iter().filter_map(|id| {
                    let name = interner.require_issued_id(*id).ok()?;
                    Some((*id, name.0))
                });
                IdNames::new(incarnation, known)
            };
            if let Ok(Some(known)) = self.read(repo, look_up).await {
                names.insert(repo.clone(), known);
            }
        }
        names
    }
}

/// As few operations as the limits of `interner_touch` allow.
fn touches(missing: &[MissingNames]) -> Vec<BatchOp> {
    let mut touches = Vec::new();
    for repo in missing {
        let touch = |names: &[String]| {
            interner_touch(names.iter().cloned())
                .repo(repo.repo.clone())
                .incarnation(repo.incarnation)
                .build()
        };
        let (mut start, mut bytes) = (0, 0);
        for (index, name) in repo.names.iter().enumerate() {
            let full = index - start == MAX_REGISTRATION_NAMES_PER_REQUEST
                || bytes + name.len() > MAX_TOUCH_BYTES;
            if full {
                touches.push(touch(&repo.names[start..index]));
                (start, bytes) = (index, 0);
            }
            bytes += name.len();
        }
        touches.push(touch(&repo.names[start..]));
    }
    touches
}
