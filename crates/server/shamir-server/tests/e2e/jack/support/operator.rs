//! The administrator over an ordinary connection: he prepares the server for its
//! callers and sees what they leave behind.

use std::net::SocketAddr;

use serde_json::Value;
use shamir_client::{Client, ConnectOptions, CredentialKey, Signable};
use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl::{self, res, GroupRef, ResourceRef};
use shamir_query_types::admin::activity::{
    ActivityKind, ActivityRequestState, ActivityRow, ActivityScope, ListActivityReq,
};
use shamir_query_types::admin::observe::{
    AuditRecord, MetricLabel, MetricValue, ReadAuditReq, ServerMetricsReq,
};
use zeroize::Zeroizing;

use super::program::{ADMIN, PASSWORD, PATIENCE};

pub(in crate::jack) struct Operator {
    client: Client,
}

impl Operator {
    pub(super) async fn log_in(server: SocketAddr) -> Self {
        let mut options = ConnectOptions::new(
            server,
            "localhost".to_owned(),
            ADMIN.to_owned(),
            Zeroizing::new(PASSWORD.as_bytes().to_vec()),
        );
        options.accept_new_host = true;
        options.connect_timeout = Some(PATIENCE);
        options.handshake_timeout = Some(PATIENCE);
        options.request_timeout = Some(PATIENCE);
        let client = Box::pin(Client::connect(options)).await;
        Self {
            client: client.expect("the login of the administrator"),
        }
    }

    pub(super) async fn log_out(self) {
        self.client.close().await;
    }

    /// The database `app` with the repository `main` and `tables` in it.
    pub(super) async fn create_app(&self, tables: &[&str]) {
        let mut database = Batch::new();
        database.create_db("app", ddl::create_db("app"));
        self.run("default", database).await;
        let mut repository = Batch::new();
        repository.create_repo("main", ddl::create_repo("main"));
        for table in tables {
            repository.create_table(*table, ddl::create_table(*table).repo("main"));
        }
        self.run("app", repository).await;
    }

    async fn run(&self, db: &str, batch: Batch) {
        let done = self.client.execute(db, batch.build()).await;
        done.unwrap_or_else(|error| panic!("a batch on {db}: {error}"));
    }

    /// An account that is used with its login keys only.
    pub(in crate::jack) async fn create_user(&self, name: &str) {
        let password = Zeroizing::new("a password nobody uses".to_owned());
        let created = self.client.create_scram_user(name, password, Vec::new());
        created.await.expect("create the account");
    }

    /// Enroll the login key `seed` for `user`; returns its `kid`.
    pub(in crate::jack) async fn enroll(&self, user: &str, seed: [u8; 32]) -> String {
        let key = CredentialKey::from_seed(seed);
        let client = &self.client;
        let challenge = client
            .begin_auth_key_enrollment(Some(user), &key, "agent")
            .await
            .expect("begin the enrollment");
        let transcript = client
            .auth_key_enrollment_transcript(Some(user), &key.public_key(), &challenge)
            .expect("what the key signs");
        let signature = key.sign(&transcript).await.expect("sign").to_vec();
        let added = client.add_auth_key(Some(user), &challenge.challenge_id, &key, signature);
        added.await.expect("enroll the key").kid
    }

    pub(in crate::jack) async fn revoke(&self, user: &str, kid: &str) {
        let revoked = self.client.revoke_auth_key(Some(user), kid).await;
        assert_eq!(revoked.expect("revoke the key"), kid);
    }

    /// The recipe of the guide for a database that only its owner uses: a new
    /// `group` with `user` in it may read `table`, and everybody else has nothing.
    pub(in crate::jack) async fn open_for_group(&self, table: &str, group: &str, user: &str) {
        let group = self.group_of(group, user).await;
        for (resource, mode) in [
            (res::database("app"), 0o750),
            (res::store("app", "main"), 0o710),
            (res::table("app", "main", table), 0o750),
        ] {
            self.chgrp(resource.clone(), group).await;
            self.chmod(resource, mode).await;
        }
    }

    /// The recipe of the guide for a database that others use through a group of
    /// theirs: the same for `table`, and theirs keeps what it has.
    pub(in crate::jack) async fn open_shared_for_group(
        &self,
        table: &str,
        group: &str,
        user: &str,
    ) {
        let group = self.group_of(group, user).await;
        self.chmod(res::database("app"), 0o755).await;
        self.chmod(res::store("app", "main"), 0o711).await;
        let table = res::table("app", "main", table);
        self.chgrp(table.clone(), group).await;
        self.chmod(table, 0o750).await;
    }

    /// The id of a new group with `user` in it.
    async fn group_of(&self, name: &str, user: &str) -> u64 {
        self.change(ddl::create_group(name)).await;
        let users = self.client.list_users("app").await;
        let users = users.expect("list the accounts");
        let user = users.iter().find(|known| known.name == user);
        let user = user.expect("the account").principal64;
        let tree = self.client.access_tree("app").await;
        let groups = tree.expect("list the groups").principals.groups;
        let group = groups.iter().find(|known| known.name == name);
        let group = group.expect("the group").id;
        let member = ddl::add_group_member(GroupRef::Id { id: group }, user);
        self.change(member).await;
        group
    }

    async fn chgrp(&self, resource: ResourceRef, group: u64) {
        let changed = self.client.chgrp("app", resource, Some(group)).await;
        changed.expect("change the group");
    }

    async fn change(&self, op: impl Signable) {
        let op = self.client.sign_op("app", op).expect("sign the change");
        let mut batch = Batch::new();
        batch.op("change", op);
        self.run("app", batch).await;
    }

    /// Let everyone who is not the owner read `table`, and nothing else.
    pub(in crate::jack) async fn open_for_reading(&self, table: &str) {
        for (resource, mode) in [
            (res::database("app"), 0o755),
            (res::store("app", "main"), 0o711),
            (res::table("app", "main", table), 0o755),
        ] {
            self.chmod(resource, mode).await;
        }
    }

    /// Let everyone do everything with `table`.
    pub(in crate::jack) async fn open_for_writing(&self, table: &str) {
        self.open_for_reading(table).await;
        self.chmod(res::table("app", "main", table), 0o777).await;
    }

    /// Leave `table` to its owner.
    pub(in crate::jack) async fn close_table(&self, table: &str) {
        self.chmod(res::table("app", "main", table), 0o700).await;
    }

    async fn chmod(&self, resource: ResourceRef, mode: u16) {
        let changed = self.client.chmod("app", resource, mode).await;
        changed.expect("change the mode");
    }

    /// The records of one event in the audit log, newest first. Those of the last
    /// moments may still be missing.
    pub(in crate::jack) async fn audited(&self, event: &str) -> Vec<AuditRecord> {
        let request = ReadAuditReq {
            event: Some(event.to_owned()),
            ..ReadAuditReq::default()
        };
        let page = self.client.read_audit("app", request).await;
        page.expect("read the audit log").records
    }

    /// Whether a request of `user` stands at a locked row.
    pub(in crate::jack) async fn sees_waiting(&self, user: &str) -> bool {
        let rows = self.activity(ActivityKind::Requests).await;
        rows.iter().any(|row| {
            matches!(
                row,
                ActivityRow::Request { user: who, state, .. }
                    if who == user && *state == ActivityRequestState::WaitingLock
            )
        })
    }

    /// The transactions and cursors that `user` has open.
    pub(in crate::jack) async fn held_by(&self, user: &str) -> usize {
        let mut held = self.activity(ActivityKind::Transactions).await;
        held.extend(self.activity(ActivityKind::Cursors).await);
        held.retain(|row| {
            matches!(
                row,
                ActivityRow::Transaction { user: who, .. } | ActivityRow::Cursor { user: who, .. }
                    if who == user
            )
        });
        held.len()
    }

    async fn activity(&self, kind: ActivityKind) -> Vec<ActivityRow> {
        let request = ListActivityReq {
            scope: ActivityScope::All,
            kind,
            limit: None,
            continuation: None,
        };
        let page = self.client.list_activity("app", request).await;
        page.expect("list the activity").rows
    }

    /// How many requests over mcp-jack ended with this outcome.
    pub(in crate::jack) async fn requests_ended(&self, outcome: &str) -> u64 {
        let request = ServerMetricsReq {
            name_prefix: Some("shamir_jack_requests_total".to_owned()),
            limit: None,
        };
        let reply = self.client.server_metrics("app", request).await;
        let samples = reply.expect("read the metrics").samples;
        let label = MetricLabel {
            name: "outcome".to_owned(),
            value: outcome.to_owned(),
        };
        let sample = samples
            .iter()
            .find(|sample| sample.labels.contains(&label))
            .unwrap_or_else(|| panic!("no series of {outcome}: {samples:?}"));
        match sample.value {
            Some(MetricValue::Counter(count)) => count,
            ref other => panic!("no counter: {other:?}"),
        }
    }
}

/// What an audit record says beside its fixed members.
pub(in crate::jack) fn details(record: &AuditRecord) -> Value {
    rmp_serde::from_slice(&record.details).expect("the details of an audit record")
}
