use shamir_query_types::batch::BatchOp;
use shamir_query_types::read::OpSlot;

use crate::batch::Batch;
use crate::ddl;

#[test]
fn repo_admin_batch_methods_build_typed_ops() {
    let mut batch = Batch::new();
    batch.alter_repo("alter", ddl::alter_repo("main"));
    batch.describe_repo("describe", ddl::describe_repo("main"));

    let request = batch.build();
    assert!(matches!(
        request.queries[&OpSlot(0)].op,
        BatchOp::AlterRepo(_)
    ));
    assert!(matches!(
        request.queries[&OpSlot(1)].op,
        BatchOp::DescribeRepo(_)
    ));
}
