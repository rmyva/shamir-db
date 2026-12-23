//! Post-reply OpSlot validation for the batch execution path: every
//! operation slot the server echoes back — in `results`, in
//! `execution_plan`, and as outer or inner key of `edge_provenance` —
//! must reference an operation the request actually contained.

use shamir_query_types::batch::BatchResponse;

use crate::error::ClientError;

pub(in crate::client::api) fn check_batch_reply_slots(
    response: &BatchResponse,
    op_count: usize,
) -> Result<(), ClientError> {
    for slot in response.results.keys() {
        if slot.0 >= op_count as u64 {
            return Err(ClientError::Protocol(format!(
                "numeric dial: the reply results carry an unexpected operation slot {} but the request has {op_count} operations",
                slot.0
            )));
        }
    }
    for row in &response.execution_plan {
        for slot in row {
            if slot.0 >= op_count as u64 {
                return Err(ClientError::Protocol(format!(
                    "numeric dial: the reply execution_plan references operation slot {} but the request has {op_count} operations",
                    slot.0
                )));
            }
        }
    }
    for (outer, deps) in response.edge_provenance.iter() {
        if outer.0 >= op_count as u64 {
            return Err(ClientError::Protocol(format!(
                "numeric dial: the reply edge_provenance key references operation slot {} but the request has {op_count} operations",
                outer.0
            )));
        }
        for slot in deps.keys() {
            if slot.0 >= op_count as u64 {
                return Err(ClientError::Protocol(format!(
                    "numeric dial: the reply edge_provenance dependency references operation slot {} but the request has {op_count} operations",
                    slot.0
                )));
            }
        }
    }
    Ok(())
}
