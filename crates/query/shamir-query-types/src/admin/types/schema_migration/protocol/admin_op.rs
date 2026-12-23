use crate::wire::codec::WireCodec;

use super::{
    SchemaMigrationApplyRequest, SchemaMigrationPlanRequest, SchemaMigrationStatusRequest,
};

#[derive(Debug, Clone, PartialEq, WireCodec)]
#[wire_codec(crate = "crate")]
pub enum SchemaMigrationAdminOp {
    ApplicationSchemaStatus(SchemaMigrationStatusRequest),
    ApplicationSchemaPlan(SchemaMigrationPlanRequest),
    ApplyApplicationSchemaMigration(SchemaMigrationApplyRequest),
}
