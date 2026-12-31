//! What becomes of an option without a value: `projectQueryResult` and its
//! neighbours (`project-result.ts`), the kinds of `typed-reply-shared.ts` and
//! `rule` (`name-reply.ts`).

use crate::reply::bytes::Reader;
use crate::request::Wire;
use crate::tables::{Field, Ty};

/// How the members of a struct say that they have no value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Absence {
    /// As `null`, whether the wire leaves them out or has nil.
    Null,
    /// They are left out.
    LeftOut,
    /// Left out where the wire leaves them out, `null` where it has nil.
    AsSent,
}

/// Structs whose empty members the client leaves out.
const LEFT_OUT: [&str; 17] = [
    "ActivityPage",
    "ActivityRow",
    "BatchResponse",
    "DurabilityOverride",
    "ExplainPlan",
    "FailedTransaction",
    "FieldRuleDto",
    "FnCall",
    "LogRecord",
    "MetricBucket",
    "MetricSample",
    "PaginationInfo",
    "QueryResult",
    "ReadAuditReply",
    "ReadLogReply",
    "SchemaMutationReceipt",
    "TransactionInfo",
];

/// Structs whose members the client passes on as they came. Every option
/// inside of an option is one of these, whatever its struct.
const AS_SENT: [&str; 8] = [
    "BufferConfigDto",
    "CatalogueDestination",
    "CatalogueIdentity",
    "CatalogueReceipt",
    "ChangesSinceRecordChange",
    "Retention",
    "SeedCatalogueLiveStatus",
    "SubscribeGrant",
];

impl Absence {
    pub(super) fn of(owner: &str, field: &Field) -> Self {
        if LEFT_OUT.contains(&owner) {
            Self::LeftOut
        } else if AS_SENT.contains(&owner)
            || (owner == "ChangesSinceResponse"
                && ["lineage_id", "history_epoch"].contains(&field.name))
            || (owner == "DbResponse"
                && ["idle_timeout_secs", "lifetime_secs"].contains(&field.name))
        {
            Self::AsSent
        } else {
            Self::Null
        }
    }

    /// Whether the value at the reader is one the client leaves out: nil, or
    /// what the codec skips when it writes canonically.
    pub(super) fn drops(self, field: &Field, reader: &Reader<'_>) -> bool {
        if self != Self::LeftOut {
            return false;
        }
        let empty = match &field.skip {
            Some(Wire::Bool(false)) => reader.at_byte(0xc2),
            Some(Wire::Array(items)) if items.is_empty() => reader.at_byte(0x90),
            Some(Wire::Map(entries)) if entries.is_empty() => reader.at_byte(0x80),
            _ => false,
        };
        empty || (matches!(field.ty, Ty::Option(_)) && reader.at_nil())
    }
}

#[cfg(test)]
pub(crate) fn named_structs() -> impl Iterator<Item = &'static str> {
    LEFT_OUT.into_iter().chain(AS_SENT)
}
