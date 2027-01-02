use shamir_engine::function::{FunctionMeta, Security};
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::QueryValue;

use crate::access::{permits, AccessError, Action, Actor, Mode, ResourceMeta, ResourcePath};
use crate::{DbError, DbResult};

use super::super::super::ShamirDb;
use super::super::db_gateway::InvokeFailure;

pub(super) const ARTIFACT_ID_FIELD: &str = "artifact_id";

pub(super) fn fresh_artifact_id() -> String {
    RecordId::new().to_string()
}

pub(super) fn artifact_id_from_record(record: &QueryValue) -> Result<Option<String>, String> {
    let QueryValue::Map(fields) = record else {
        return Err("function catalogue row is not a map".to_string());
    };
    match fields.get(ARTIFACT_ID_FIELD) {
        None => Ok(None),
        Some(QueryValue::Str(artifact_id)) => Ok(Some(artifact_id.clone())),
        Some(_) => Err("function catalogue artifact_id is not a string".to_string()),
    }
}

impl ShamirDb {
    pub(super) async fn authorize_function_row_action(
        &self,
        actor: &Actor,
        name: &str,
        record: Option<&QueryValue>,
        action: Action,
    ) -> Result<(), AccessError> {
        let path = ResourcePath::function(name);
        let denied = || AccessError {
            actor: actor.clone(),
            path: path.to_string(),
            action,
        };
        if matches!(actor, Actor::System | Actor::Admin(_)) {
            return Ok(());
        }

        let meta = record.map(ResourceMeta::from_record).unwrap_or_default();
        let in_group = match (actor, meta.group) {
            (Actor::User(user_id), Some(group_id)) => self
                .user_in_group(*user_id, group_id)
                .await
                .map_err(|_| denied())?,
            _ => false,
        };
        if permits(actor, &meta, action, in_group) {
            Ok(())
        } else {
            Err(denied())
        }
    }

    pub(super) async fn authorize_function_replacement(
        &self,
        actor: &Actor,
        name: &str,
        existing: &QueryValue,
        new_security: Security,
    ) -> DbResult<()> {
        let path = ResourcePath::function(name);
        self.authorize_access(actor, &path, Action::Write)
            .await
            .map_err(|error| DbError::Function(error.to_string()))?;

        let owner = ResourceMeta::owner_field(existing);
        if owner
            .as_ref()
            .is_some_and(|owner| actor.to_owner_id() == owner.to_owner_id())
            || self
                .authorize_access(actor, &ResourcePath::Root, Action::Manage)
                .await
                .is_ok()
        {
            return Ok(());
        }
        if owner.is_none() {
            return Err(DbError::Function(
                crate::access::AccessError {
                    actor: actor.clone(),
                    path: path.to_string(),
                    action: Action::Write,
                }
                .to_string(),
            ));
        }

        let current = FunctionMeta::try_from_record(existing)
            .map_err(|error| DbError::Function(error.to_string()))?;
        let existing_meta = ResourceMeta::from_record(existing);
        if current.security == Security::Invoker
            && !Mode::is_setuid(existing_meta.mode)
            && new_security == Security::Invoker
        {
            return Ok(());
        }
        Err(DbError::Function(
            crate::access::AccessError {
                actor: actor.clone(),
                path: path.to_string(),
                action: Action::Write,
            }
            .to_string(),
        ))
    }
}

/// Catalogue field: identity of the database a function was written for.
pub(super) const HOME_DB_FIELD: &str = "home_db";

/// Catalogue field: owner id of the actor who last wrote the body.
pub(super) const WRITTEN_BY_FIELD: &str = "written_by";

impl ShamirDb {
    /// `folder/name` is created inside `folder`: the folder must allow it.
    pub(super) async fn authorize_function_folder_create(
        &self,
        actor: &Actor,
        name: &str,
    ) -> DbResult<()> {
        let mut segments: Vec<String> = name.split('/').map(str::to_string).collect();
        segments.pop();
        if segments.is_empty() {
            return Ok(());
        }
        let folder = ResourcePath::FunctionFolder { path: segments };
        self.authorize_access(actor, &folder, Action::Create)
            .await
            .map_err(|e| DbError::Function(e.to_string()))
    }

    /// A function that runs as its owner (definer, setuid) runs only in the
    /// database it was written for. A row without one predates the binding,
    /// or was created through the embedded API.
    pub(super) fn refuse_foreign_database(
        &self,
        name: &str,
        record: Option<&QueryValue>,
        db_name: Option<&str>,
    ) -> Result<(), InvokeFailure> {
        let home = record
            .and_then(|record| record.get(HOME_DB_FIELD))
            .and_then(QueryValue::as_str);
        let (Some(home), Some(db_name)) = (home, db_name) else {
            return Ok(());
        };
        let here = self
            .database_identity_for_fence(db_name)
            .map(|identity| identity.to_string());
        if here.as_deref() == Some(home) {
            return Ok(());
        }
        Err(InvokeFailure::Refused {
            code: "access_denied".to_string(),
            error: DbError::Function(format!(
                "access denied: function '{name}' runs only in the database it was written for"
            )),
        })
    }
}
