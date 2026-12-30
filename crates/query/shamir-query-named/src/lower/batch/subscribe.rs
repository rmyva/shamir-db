//! Subscriptions and calls: structs by the tables, in a scope of their own.

use crate::json::{Json, Members, Place};
use crate::lower::scope::Scope;
use crate::lower::Lowering;
use crate::request::{repo_of_table, NameUse, Wire, MAIN};
use crate::NamedError;

impl<'j> Lowering<'_, 'j> {
    /// A subscription is compiled once and lives on: a name that does not
    /// exist yet would match nothing for good (`refuseAbsentSubscriptions`).
    pub(in crate::lower) fn subscribe(
        &self,
        members: Members<'j>,
        at: &Place<'_>,
        scope: &Scope<'_>,
    ) -> Result<Wire<'j>, NamedError> {
        let scope = Scope {
            usage: NameUse::Write,
            subscription: true,
            ..*scope
        };
        self.plain("SubscribeOp", members, at, &scope)
    }

    pub(in crate::lower) fn subscription_source(
        &self,
        members: Members<'j>,
        at: &Place<'_>,
        scope: &Scope<'_>,
    ) -> Result<Wire<'j>, NamedError> {
        let scope = &scope.in_repo(members.get("table").map(repo_of_table));
        self.plain("SubscriptionSource", members, at, scope)
    }

    pub(in crate::lower) fn call(
        &self,
        members: Members<'j>,
        at: &Place<'_>,
        scope: &Scope<'_>,
    ) -> Result<Wire<'j>, NamedError> {
        let repo = members.get("repo").and_then(Json::as_str).unwrap_or(MAIN);
        self.plain("CallOp", members, at, &scope.in_repo(Some(repo)))
    }
}
