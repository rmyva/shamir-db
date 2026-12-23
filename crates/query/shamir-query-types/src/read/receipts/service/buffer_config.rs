//! Reply id 20: buffer configuration GET/SET/ALTER payload.
//!
//! `{0: config, 1: op_kind, 2: table, 3: repo}`. The SET/ALTER producer MUST
//! build this payload from the POST-mutation in-memory state so the reply can
//! no longer fail after a committed mutation (owner decision, stage-2 freeze).

use crate::admin::BufferConfigDto;
use crate::read::receipts::base::numeric_wire::numeric_serde_fields;
use crate::read::receipts::base::numeric_wire::numeric_u8_enum;

/// Reply id 20 payload.
#[derive(Debug, Clone, PartialEq)]
pub struct BufferConfigReceipt {
    pub config: Option<Option<BufferConfigDto>>,
    pub op_kind: BufferConfigOpKind,
    pub table: String,
    pub repo: String,
}

/// Which buffer-config op produced the receipt; tags 0 Get, 1 Set, 2 Alter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BufferConfigOpKind {
    Get,
    Set,
    Alter,
}

numeric_u8_enum!(BufferConfigOpKind, Get => 0, Set => 1, Alter => 2);

mod numeric {
    use serde::{Deserialize, Serialize};

    use crate::admin::BufferConfigDto;

    use super::BufferConfigOpKind;

    #[derive(Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    pub(super) struct MirrorBufferConfig {
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "crate::read::receipts::base::numeric_wire::deserialize_double_option"
        )]
        pub config: Option<Option<BufferConfigDto>>,
        pub op_kind: BufferConfigOpKind,
        pub table: String,
        pub repo: String,
    }
}

numeric_serde_fields!(
    BufferConfigReceipt,
    numeric,
    MirrorBufferConfig,
    [config, op_kind, table, repo]
);
