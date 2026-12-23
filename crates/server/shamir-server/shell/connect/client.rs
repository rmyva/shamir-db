//! Shell session client handle over one verified authenticated connection.

use shamir_client::{
    ActiveKeysChoice, AuthKeyView, Client, ClientError, CredentialKey, KeyEnrollmentChallenge,
    RestSession,
};
use shamir_query_types::admin::activity::{
    ActivityPage, CancelOutcome, ListActivityReq, RequestExecId,
};
use shamir_query_types::admin::ResourceRef;
use shamir_query_types::batch::{BatchRequest, BatchResponse};
use zeroize::Zeroizing;

use super::scram::request_error;
use crate::shell::output::ShellError;

/// Shell-only dispatch handle; the parser gates commands before a request
/// reaches this client.
pub(in crate::shell) struct SessionClient {
    client: Client,
}

impl SessionClient {
    pub(in crate::shell) fn new(client: Client) -> Self {
        Self { client }
    }

    /// Open the REST session of this login for `authority`.
    /// cancel-safe: NO — a cancelled request may remain in flight.
    pub(in crate::shell) async fn open_rest_session(
        &self,
        authority: &str,
    ) -> Result<RestSession, ShellError> {
        self.client
            .open_rest_session(authority)
            .await
            .map_err(request_error)
    }

    /// One stateless batch over REST, never resent.
    /// cancel-safe: NO — a sent request may still execute.
    pub(in crate::shell) async fn rest_execute(
        &self,
        rest: &RestSession,
        db: &str,
        batch: BatchRequest,
    ) -> Result<BatchResponse, ClientError> {
        rest.execute(&self.client, db, batch).await
    }

    /// The SDK client, for the commands that call it directly.
    pub(in crate::shell) fn sdk(&self) -> &Client {
        &self.client
    }

    /// Post-projection output hook. A SCRAM session holds no bearer
    /// credential that a catalogue reply could reflect, so nothing is checked.
    pub(in crate::shell) fn check_catalogue_output(
        &self,
        _projected: &serde_json::Value,
    ) -> Result<(), ShellError> {
        Ok(())
    }

    /// End this session on the server (with `others` every other session of
    /// the account too); the client is gone afterwards. cancel-safe: NO.
    pub(in crate::shell) async fn logout(self, others: bool) -> Result<u32, ShellError> {
        self.client.logout(others).await.map_err(request_error)
    }

    /// End the sessions of `user`, or one by its handle. cancel-safe: NO.
    pub(in crate::shell) async fn kick_sessions(
        &self,
        user: &str,
        session: Option<u64>,
    ) -> Result<u32, ShellError> {
        self.client
            .kick_sessions(user, session)
            .await
            .map_err(request_error)
    }

    /// cancel-safe: NO — a cancelled Ping may remain in flight; do not retry.
    pub(in crate::shell) async fn ping(&self) -> Result<(), ClientError> {
        self.client.ping().await
    }

    /// cancel-safe: NO — a cancelled command may remain in flight; do not retry.
    pub(in crate::shell) async fn execute(
        &self,
        db: &str,
        batch: BatchRequest,
    ) -> Result<BatchResponse, ClientError> {
        self.client.execute(db, batch).await
    }

    /// Execute and de-intern id-keyed rows through the cached repo dictionary
    /// (tag-22 `Full` maps become name-keyed `Direct` rows). Call
    /// [`Self::dump_repo`] first for the target repo.
    pub(in crate::shell) async fn execute_deinterned(
        &self,
        db: &str,
        batch: BatchRequest,
    ) -> Result<BatchResponse, ClientError> {
        self.client.execute_with_touch(db, batch).await
    }

    /// Populate the client's per-repo dictionary cache (op 60 dump).
    pub(in crate::shell) async fn dump_repo(&self, db: &str, repo: &str) -> Result<(), ShellError> {
        self.client.dump_repo(db, repo).await.map_err(request_error)
    }

    /// Bring the cached dictionary up to date; refused when the repository was
    /// replaced since it was fetched.
    pub(in crate::shell) async fn refresh_repo(
        &self,
        db: &str,
        repo: &str,
    ) -> Result<(), ShellError> {
        self.client
            .refresh_repo(db, repo)
            .await
            .map_err(request_error)
    }

    /// Resolve one interned field id to its spelling from the cached
    /// dictionary.
    pub(in crate::shell) fn field_name(&self, db: &str, repo: &str, id: u64) -> Option<String> {
        self.client.field_name(db, repo, id)
    }

    /// Read-only operator status observation (admin-shell PR3, P1; design
    /// §4.2). cancel-safe: NO — a cancelled request may remain in flight.
    pub(in crate::shell) async fn status(
        &self,
    ) -> Result<shamir_query_types::wire::db_message::OperatorStatus, ShellError> {
        self.client.operator_status().await.map_err(request_error)
    }

    /// Typed exact-key point read (admin-shell PR3, P2; design §4.4).
    /// Not a cursor: no cursor is created or consumed. cancel-safe: NO — a
    /// cancelled request may remain in flight.
    pub(in crate::shell) async fn get_record(
        &self,
        db: &str,
        repo: &str,
        table: &str,
        key: shamir_types::types::record_id::RecordId,
        incarnation: [u8; 16],
    ) -> Result<shamir_query_types::read::QueryRecord, ShellError> {
        self.client
            .get_record(db, repo, table, key, incarnation)
            .await
            .map_err(request_error)
    }

    /// Operator activity view (admin-shell PR4; design §4.5).
    /// cancel-safe: NO — a cancelled request may remain in flight.
    pub(in crate::shell) async fn list_activity(
        &self,
        db: &str,
        request: ListActivityReq,
    ) -> Result<ActivityPage, ShellError> {
        self.client
            .list_activity(db, request)
            .await
            .map_err(request_error)
    }

    /// Cooperative cancellation of one request execution (admin-shell PR4;
    /// design §4.5). cancel-safe: NO — a cancelled request may remain in flight.
    pub(in crate::shell) async fn cancel_request(
        &self,
        db: &str,
        id: RequestExecId,
    ) -> Result<CancelOutcome, ShellError> {
        self.client
            .cancel_request(db, id)
            .await
            .map_err(request_error)
    }

    pub(in crate::shell) async fn start_export(
        &self,
        db: &str,
        op: shamir_query_builder::ddl::migration::StartExport,
    ) -> Result<shamir_client::ExportStartReceipt, ShellError> {
        self.client
            .start_export(db, op)
            .await
            .map_err(request_error)
    }

    pub(in crate::shell) async fn export_status(
        &self,
        db: &str,
    ) -> Result<shamir_client::ExportStatusReceipt, ShellError> {
        self.client.export_status(db).await.map_err(request_error)
    }

    pub(in crate::shell) async fn cancel_export(
        &self,
        db: &str,
    ) -> Result<shamir_client::ExportCancelReceipt, ShellError> {
        self.client.cancel_export(db).await.map_err(request_error)
    }

    /// Change mode bits on a securable resource (admin-shell R5 PR4; design
    /// §4.3). cancel-safe: NO — a cancelled request may remain in flight.
    pub(in crate::shell) async fn chmod(
        &self,
        db: &str,
        resource: ResourceRef,
        mode: u16,
    ) -> Result<shamir_client::ChmodAckReceipt, ShellError> {
        self.client
            .chmod(db, resource, mode)
            .await
            .map_err(request_error)
    }

    /// Change owner on one securable resource (admin-shell R5 PR4; design
    /// §4.3). cancel-safe: NO — a cancelled request may remain in flight.
    pub(in crate::shell) async fn chown(
        &self,
        db: &str,
        resource: ResourceRef,
        owner: u64,
    ) -> Result<shamir_client::ChownAckReceipt, ShellError> {
        self.client
            .chown(db, resource, owner)
            .await
            .map_err(request_error)
    }

    /// Change or clear the group of one securable resource (admin-shell R5
    /// PR4; design §4.3). cancel-safe: NO — a cancelled request may remain in flight.
    pub(in crate::shell) async fn chgrp(
        &self,
        db: &str,
        resource: ResourceRef,
        group: Option<u64>,
    ) -> Result<shamir_client::ChgrpAckReceipt, ShellError> {
        self.client
            .chgrp(db, resource, group)
            .await
            .map_err(request_error)
    }

    /// Change the password of the logged-in account; the server then ends
    /// this session too. cancel-safe: NO.
    pub(in crate::shell) async fn change_password(
        &self,
        old_password: Zeroizing<Vec<u8>>,
        new_password: Zeroizing<Vec<u8>>,
        active_keys: ActiveKeysChoice,
    ) -> Result<(), ShellError> {
        self.client
            .change_password(old_password, new_password, active_keys)
            .await
            .map_err(request_error)
    }

    /// List administerable auth keys (list 28). cancel-safe: NO.
    pub(in crate::shell) async fn list_auth_keys(
        &self,
        for_user: Option<&str>,
    ) -> Result<Vec<AuthKeyView>, ShellError> {
        self.client
            .list_auth_keys(for_user)
            .await
            .map_err(request_error)
    }

    /// Begin auth-key enrollment (id 29). cancel-safe: NO.
    pub(in crate::shell) async fn begin_auth_key_enrollment(
        &self,
        for_user: Option<&str>,
        credential: &CredentialKey,
        label: &str,
    ) -> Result<KeyEnrollmentChallenge, ShellError> {
        self.client
            .begin_auth_key_enrollment(for_user, credential, label)
            .await
            .map_err(request_error)
    }

    /// Sign the enrollment transcript of `challenge` with the new key; a
    /// challenge the client refuses is never signed.
    pub(in crate::shell) async fn sign_enrollment(
        &self,
        for_user: Option<&str>,
        credential: &CredentialKey,
        challenge: &KeyEnrollmentChallenge,
    ) -> Result<Vec<u8>, ShellError> {
        let transcript = self
            .client
            .auth_key_enrollment_transcript(for_user, &credential.public_key(), challenge)
            .map_err(request_error)?;
        let signature = credential.sign(&transcript).await.map_err(request_error)?;
        Ok(signature.to_vec())
    }

    /// Complete auth-key enrollment (id 30). cancel-safe: NO.
    pub(in crate::shell) async fn add_auth_key(
        &self,
        for_user: Option<&str>,
        challenge_id: &str,
        credential: &CredentialKey,
        signature: Vec<u8>,
    ) -> Result<AuthKeyView, ShellError> {
        self.client
            .add_auth_key(for_user, challenge_id, credential, signature)
            .await
            .map_err(request_error)
    }

    /// Revoke an auth key (id 31). cancel-safe: NO.
    pub(in crate::shell) async fn revoke_auth_key(
        &self,
        for_user: Option<&str>,
        kid: &str,
    ) -> Result<String, ShellError> {
        self.client
            .revoke_auth_key(for_user, kid)
            .await
            .map_err(request_error)
    }
}
