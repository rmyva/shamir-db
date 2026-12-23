//! `ListActivity` request DTO and its selector enums (R4b step 1, §5.1).
//!
//! Pure wire/serde types: classification (read-only, server-owned state
//! introspection) lives in `BatchOp`, execution in the server's admin
//! handler. `All` sees every user's rows (needs the server-side
//! `ActivityView` permission); `Own` is open to any authenticated user and
//! is filtered server-side.
//!
//! Surface restriction: the operation is a SCRAM-session surface only —
//! API-token (bearer-token) requests are denied server-side
//! (`token_request_denied`, `shamir-server-security` `http_rest/scope.rs`),
//! with no policy change to the typed surface.

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Scope of an activity listing.
///
/// Scope widens what the server renders; it never widens who may call:
/// the operation itself is denied for API-token requests (SCRAM sessions
/// only) before the scope is evaluated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActivityScope {
    /// Every user's rows (requires server-side `ActivityView` + `Manage`).
    All,
    /// Only the calling user's rows (any authenticated user).
    Own,
}

/// Which registry the listing renders.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActivityKind {
    Sessions,
    Requests,
    Transactions,
    Cursors,
    /// All four registries in one page.
    All,
}

/// `ListActivity` request — one bounded page of the activity view.
///
/// Numeric wire payload: the fields map to declaration indexes 0..3; the
/// `list_activity` operation routing is carried by `BatchOp`, not here.
#[derive(Debug, Clone, PartialEq)]
pub struct ListActivityReq {
    /// Which users' rows to render.
    pub scope: ActivityScope,
    /// Which registry to render.
    pub kind: ActivityKind,
    /// Requested page size; server applies its own global cap (default 256).
    pub limit: Option<u32>,
    /// Opaque continuation token from a previous [`crate::admin::activity::ActivityPage`].
    pub continuation: Option<String>,
}

impl Serialize for ListActivityReq {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Wire<'a> {
            scope: &'a ActivityScope,
            kind: &'a ActivityKind,
            #[serde(skip_serializing_if = "Option::is_none")]
            limit: Option<&'a u32>,
            #[serde(skip_serializing_if = "Option::is_none")]
            continuation: Option<&'a str>,
        }
        Wire {
            scope: &self.scope,
            kind: &self.kind,
            limit: self.limit.as_ref(),
            continuation: self.continuation.as_deref(),
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for ListActivityReq {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Wire {
            scope: ActivityScope,
            kind: ActivityKind,
            #[serde(default)]
            limit: Option<u32>,
            #[serde(default)]
            continuation: Option<String>,
        }
        Wire::deserialize(deserializer).map(|wire| Self {
            scope: wire.scope,
            kind: wire.kind,
            limit: wire.limit,
            continuation: wire.continuation,
        })
    }
}
