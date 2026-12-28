use shamir_collections::{new_map, TMap};

use crate::batch::{
    subscription_reserved_field, BatchLimits, BatchOp, BatchRequest, QueryEntry, SubBatchOp,
};
use crate::filter::{Filter, FilterValue};
use crate::read::{
    FieldId, FieldTarget, IdPath, OpSlot, ReadQuery, RESERVED_ABSENT_FIELD_ID_FLOOR,
};
use crate::subscribe::{DeliverMode, SubscribeOp, SubscriptionSource};
use crate::TableRef;

fn eq(id: u64) -> Filter {
    let path = IdPath::new(vec![FieldId::new(id).unwrap()]).unwrap();
    Filter::Eq {
        field: FieldTarget::Source(path),
        value: FilterValue::Int(1),
    }
}

fn subscribe(filter: Option<Filter>, deliver: DeliverMode) -> SubscribeOp {
    SubscribeOp {
        subscribe: vec![SubscriptionSource {
            table: TableRef::new("t"),
            filter,
            events: Default::default(),
        }],
        deliver,
        initial: false,
        from_version: None,
        incarnations: false,
    }
}

#[test]
fn an_issued_id_is_not_reserved() {
    let op = subscribe(Some(eq(7)), DeliverMode::Records);
    assert_eq!(subscription_reserved_field(&op), None);
}

#[test]
fn a_source_filter_on_an_absent_id_is_found() {
    for id in [u64::MAX, u64::MAX - 1, RESERVED_ABSENT_FIELD_ID_FLOOR] {
        let filter = Filter::Not {
            filter: Box::new(eq(id)),
        };
        let op = subscribe(Some(filter), DeliverMode::Records);
        assert_eq!(subscription_reserved_field(&op), FieldId::new(id));
    }
}

#[test]
fn a_delivered_batch_body_is_searched() {
    let mut read = ReadQuery::new("t");
    read.r#where = Some(eq(u64::MAX));
    let mut queries: TMap<OpSlot, QueryEntry> = new_map();
    queries.insert(
        OpSlot(0),
        QueryEntry {
            op: BatchOp::Read(read),
            when: None,
            return_result: true,
            after: Vec::new(),
            abort_on_skip: false,
        },
    );
    let batch = BatchRequest::default()
        .with_id(1)
        .with_name(None)
        .with_transactional(false)
        .with_isolation(None)
        .with_visibility_wait(None)
        .with_durability(None)
        .with_index_visibility(None)
        .with_queries(queries)
        .with_return_all(true)
        .with_return_only(None)
        .with_limits(BatchLimits::default())
        .with_interner_epochs(new_map())
        .with_scopes(Vec::new());
    let deliver = DeliverMode::Batch(SubBatchOp {
        batch,
        bind: new_map(),
    });
    let op = subscribe(None, deliver);
    assert_eq!(subscription_reserved_field(&op), FieldId::new(u64::MAX));
}
