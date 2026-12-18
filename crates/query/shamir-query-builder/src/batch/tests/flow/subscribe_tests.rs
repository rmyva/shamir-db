use shamir_collections::TMap;
use shamir_query_types::batch::{BatchOp, BatchPlanner, SubBatchOp};
use shamir_query_types::call::CallOp;
use shamir_query_types::filter::FilterValue;
use shamir_query_types::read::{BindingSlot, FieldId};
use shamir_query_types::subscribe::{DeliverMode, EventMask};
use shamir_query_types::TableRef;

use std::rc::Rc;

use crate::batch::subscribe::{SourceBuilder, Subscribe};
use crate::batch::Batch;
use crate::bind;
use crate::dict::{DictError, FieldResolver};
use crate::query::Query;
use crate::{filter, val};

// ── dictionary scope ────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, Default)]
struct TestDict;

fn fid(name: &str) -> FieldId {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in name.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    FieldId::new(hash).expect("FNV-1a hash must be nonzero")
}

impl FieldResolver for TestDict {
    fn field(&self, name: &str) -> Result<FieldId, DictError> {
        Ok(fid(name))
    }
}

fn scope() -> Rc<dyn FieldResolver> {
    Rc::new(TestDict)
}

#[test]
fn subscription_scoped_refs_match_planner() {
    // Binding slot 0 is the first declared binding; op slots 0/1/2 are the
    // numeric stand-ins for the old textual aliases (see below for what each
    // mode binds).
    let source = SourceBuilder::table(TableRef::new("messages"))
        .filter(filter::eq(scope().as_ref(), "id", val::qref_all(0)).expect("field resolved"))
        .build();
    let mut inner = Batch::new();
    inner
        .try_query(
            "child",
            Query::from("messages")
                .with_scope(scope())
                .where_eq("id", val::qref_all(0)),
        )
        .unwrap();
    let mut bind = shamir_collections::new_map();
    bind.insert(BindingSlot(0), val::qref_all(0));
    let modes = [
        DeliverMode::Records,
        DeliverMode::Keys,
        DeliverMode::Batch(SubBatchOp {
            batch: inner.build(),
            bind,
        }),
        DeliverMode::Call(CallOp {
            call: "notify".into(),
            repo: "main".into(),
            params: vec![val::qref_all(0)],
        }),
    ];
    for mode in modes {
        let mut op = Subscribe::source(source.clone()).build();
        op.deliver = mode;
        let mut batch = Batch::new();
        batch.subscribe("sub", op);
        let request = batch.build();
        // The planner's wildcard arm ignores Subscribe, including its sources
        // and all delivery payloads, when extracting outer dependencies.
        assert!(BatchPlanner::plan(&request.queries, &request.limits).is_ok());
        assert!(batch.try_build().is_ok());
    }
}

#[test]
fn subscribe_table_round_trip() {
    let op = Subscribe::table("messages").build();
    let bytes = rmp_serde::to_vec_named(&op).expect("serialize");
    let decoded: shamir_query_types::subscribe::SubscribeOp =
        rmp_serde::from_slice(&bytes).expect("deserialize");
    assert_eq!(decoded, op);
}

#[test]
fn subscribe_with_filter_via_source_builder() {
    let source = SourceBuilder::table(TableRef::with_repo("main", "messages"))
        .filter(filter::eq(scope().as_ref(), "status", val::lit("active")).expect("field resolved"))
        .events(EventMask::Put)
        .build();
    let op = Subscribe::source(source).build();
    assert_eq!(op.subscribe.len(), 1);
    assert!(op.subscribe[0].filter.is_some());
    assert_eq!(op.subscribe[0].events, EventMask::Put);
}

#[test]
fn subscribe_all_fields() {
    let op = Subscribe::table("messages")
        .deliver_keys()
        .with_initial()
        .from_version(100)
        .build();
    assert_eq!(op.deliver, DeliverMode::Keys);
    assert!(op.initial);
    assert_eq!(op.from_version, Some(100));
}

#[test]
fn batch_subscribe_op() {
    let mut batch = Batch::new();
    batch.subscribe("sub", Subscribe::table("messages").build());
    let req = batch.build();
    let entry = req
        .queries
        .get(&shamir_query_types::read::OpSlot(0))
        .expect("missing sub entry");
    assert!(matches!(&entry.op, BatchOp::Subscribe(_)));
}

#[test]
fn batch_unsubscribe_op() {
    let mut batch = Batch::new();
    batch.unsubscribe("unsub", 42);
    let req = batch.build();
    let entry = req
        .queries
        .get(&shamir_query_types::read::OpSlot(0))
        .expect("missing unsub entry");
    match &entry.op {
        BatchOp::Unsubscribe(op) => assert_eq!(op.unsubscribe, 42),
        other => panic!("expected Unsubscribe, got {:?}", other),
    }
}

#[test]
fn bind_macro_produces_tmap() {
    let map: TMap<String, FilterValue> = bind! {
        "x" => val::lit(1),
        "y" => val::lit("hello"),
    };
    assert_eq!(map.len(), 2);
    assert!(map.contains_key("x"));
    assert!(map.contains_key("y"));
}
