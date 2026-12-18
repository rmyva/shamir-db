use shamir_db::engine::tx::ReplicatedEvent;
use shamir_query_types::wire::replicated::{
    ReplicatedChangeOp as WireChangeOp, ReplicatedEvent as WireReplicatedEvent,
    ReplicatedRecordChange as WireChange,
};

pub(crate) fn wire_events(events: &[ReplicatedEvent]) -> Vec<WireReplicatedEvent> {
    events
        .iter()
        .map(|event| WireReplicatedEvent {
            repo: event.event.repo.clone(),
            commit_version: event.event.commit_version,
            tx_id: event.event.tx_id,
            actor: event.event.actor.clone(),
            timestamp_ns: event.event.timestamp_ns,
            changes: event
                .event
                .changes
                .iter()
                .map(|change| WireChange {
                    table: change.table.clone(),
                    key: change.key.to_vec(),
                    op: match change.op {
                        shamir_db::engine::tx::ChangeOp::Put => WireChangeOp::Put,
                        shamir_db::engine::tx::ChangeOp::Delete => WireChangeOp::Delete,
                    },
                    value: change.value.as_ref().map(|value| value.to_vec()),
                })
                .collect(),
            field_bindings: event.field_bindings.clone(),
        })
        .collect()
}

pub(crate) fn pull_body_events(bytes: &[u8]) -> Vec<ReplicatedEvent> {
    crate::replication::follower_loop::loop_body::decode_events_strict(bytes)
        .expect("producer numeric events decode")
}

/// The field-dictionary resolver + wire scope for one repo, built together:
/// every op built with `resolver` must run in a batch carrying `scope`,
/// otherwise admission refuses with `unknown_repo_scope`. Panics on
/// failure: a fixture that cannot register its own fields is a broken
/// fixture. Mirrors the engine-lane `field_scope` fixtures.
pub(crate) async fn field_scope(
    db: &shamir_db::ShamirDb,
    db_name: &str,
    repo: &str,
    fields: &[&str],
) -> (
    std::rc::Rc<dyn shamir_query_builder::dict::FieldResolver>,
    shamir_query_types::read::ScopeTable,
) {
    let database = db
        .get_db(db_name)
        .unwrap_or_else(|| panic!("fixture db {db_name} not found"));
    let repo_instance = database
        .get_repo(repo)
        .unwrap_or_else(|| panic!("fixture repo {db_name}.{repo} not found"));
    let permit = repo_instance
        .write_domain()
        .admit()
        .await
        .unwrap_or_else(|e| panic!("fixture write admission: {e}"));
    let fence = repo_instance
        .dictionary_incarnation_admitted(&permit)
        .await
        .unwrap_or_else(|e| panic!("fixture dictionary fence: {e}"));
    let mgr = repo_instance
        .repo_interner()
        .await
        .unwrap_or_else(|e| panic!("fixture interner manager: {e}"));
    let interner = mgr
        .get()
        .await
        .unwrap_or_else(|e| panic!("fixture interner: {e}"));
    let mut dict = shamir_query_builder::dict::LocalFieldDictionary::new();
    for field in fields {
        let key = interner
            .touch_ind(field)
            .unwrap_or_else(|e| panic!("fixture interner touch {field:?}: {e}"))
            .into_key();
        let id = shamir_query_types::read::FieldId::new(key.id())
            .expect("fixture interner issued a zero id");
        dict.touch(field, id)
            .expect("fixture dictionary touch failed");
    }
    (
        std::rc::Rc::new(dict),
        shamir_query_types::read::ScopeTable {
            repo: repo.to_string(),
            incarnation: fence.incarnation.to_vec(),
        },
    )
}
