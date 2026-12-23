//! `ListShapeStats` request DTO (R4b step 4).
//!
//! Pure wire/serde type: classification (read-only introspection of the
//! node-local shape registry) lives in `BatchOp`, execution in the server's
//! admin handler. The listing is a SCRAM-session surface only — API-token
//! (bearer-token) requests are denied server-side, with no policy change to
//! the typed surface.

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// `ListShapeStats` request — one bounded page of per-shape statistics for
/// ONE repository.
///
/// `limit` defaults to 50 server-side and is clamped to the registry cap
/// (256). The page is ordered by `total_nanos` desc, then `executions` desc,
/// then `shape_hex` asc.
///
/// Numeric wire payload: `repo` and `limit` map to declaration indexes 0
/// and 1; the `list_shape_stats` routing is carried by `BatchOp`, not here.
#[derive(Debug, Clone, PartialEq)]
pub struct ListShapeStatsReq {
    /// Repository whose shape registry is rendered.
    pub repo: String,
    /// Requested page size; `None` means the server default (50), and any
    /// value is clamped to the registry cap (256).
    pub limit: Option<u32>,
}

impl Serialize for ListShapeStatsReq {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Wire<'a> {
            repo: &'a str,
            #[serde(skip_serializing_if = "Option::is_none")]
            limit: Option<&'a u32>,
        }
        Wire {
            repo: &self.repo,
            limit: self.limit.as_ref(),
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for ListShapeStatsReq {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Wire {
            repo: String,
            #[serde(default)]
            limit: Option<u32>,
        }
        Wire::deserialize(deserializer).map(|wire| Self {
            repo: wire.repo,
            limit: wire.limit,
        })
    }
}
