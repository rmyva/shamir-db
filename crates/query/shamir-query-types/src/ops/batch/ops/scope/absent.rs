//! Reserved absent field ids in a subscription: it is compiled once and lives
//! on, so an id that no record can ever carry would stay wrong for good.

use super::field_usage::FieldUsage;
use crate::batch::{BatchOp, BatchTreeVisitor};
use crate::read::FieldId;
use crate::subscribe::deliver_mode::DeliverMode;
use crate::subscribe::SubscribeOp;

/// A reserved absent field id the source filters or the delivery of `op` use.
pub fn subscription_reserved_field(op: &SubscribeOp) -> Option<FieldId> {
    let mut usage = FieldUsage::default();
    for filter in op.subscribe.iter().filter_map(|s| s.filter.as_ref()) {
        usage.filter(filter);
    }
    match &op.deliver {
        DeliverMode::Call(call) => call.params.iter().for_each(|p| usage.value(p)),
        DeliverMode::Batch(sub) => {
            sub.bind.values().for_each(|v| usage.value(v));
            for visit in BatchTreeVisitor::new(&sub.batch.queries) {
                if let Some(when) = &visit.entry.when {
                    usage.filter(when);
                }
                match &visit.entry.op {
                    BatchOp::Read(query) => usage.read(query),
                    BatchOp::Update(update) => {
                        if let Some(filter) = &update.where_clause {
                            usage.filter(filter);
                        }
                        usage.data(&update.set);
                    }
                    BatchOp::Set(set) => {
                        usage.data(&set.key);
                        usage.data(&set.value);
                    }
                    BatchOp::Delete(delete) => usage.filter(&delete.where_clause),
                    BatchOp::Call(call) => call.params.iter().for_each(|p| usage.value(p)),
                    BatchOp::Batch(inner) => inner.bind.values().for_each(|v| usage.value(v)),
                    BatchOp::ForEach(for_each) => usage.value(&for_each.over),
                    _ => {}
                }
            }
        }
        DeliverMode::Records | DeliverMode::Keys => {}
    }
    usage.reserved_field()
}
