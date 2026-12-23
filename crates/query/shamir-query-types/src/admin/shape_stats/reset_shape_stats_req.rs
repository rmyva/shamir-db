//! `ResetShapeStats` request DTO (R4b step 4).
//!
//! Pure wire/serde type: classification (local telemetry wipe) lives in
//! `BatchOp`, execution in the server's admin handler. The reset is a
//! SCRAM-session surface only — API-token (bearer-token) requests are denied
//! server-side, with no policy change to the typed surface.

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// `ResetShapeStats` request — wipes one repository's shape registry,
/// including the `(other)` fold row.
///
/// Not audited as data, only as an admin op.
///
/// Numeric wire payload: `repo` maps to declaration index 0; the
/// `reset_shape_stats` routing is carried by `BatchOp`, not here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResetShapeStatsReq {
    /// Repository whose shape registry is wiped.
    pub repo: String,
}

impl Serialize for ResetShapeStatsReq {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Wire<'a> {
            repo: &'a str,
        }
        Wire { repo: &self.repo }.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for ResetShapeStatsReq {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Wire {
            repo: String,
        }
        Wire::deserialize(deserializer).map(|wire| Self { repo: wire.repo })
    }
}
