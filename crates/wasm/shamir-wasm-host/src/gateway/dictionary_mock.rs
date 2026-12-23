//! Test helper: a [`DbGateway`] serving dictionary snapshots, touches and
//! refreshes (fkw4 §2; consumed by the lane-7 fixture migration). All three
//! dictionary methods reply with the BatchOp-60 `DictionarySnapshot`
//! payload shape `{1:Inc, 2:W, 3:[[F,name]…]}` — the same shape the real
//! gateway returns.

use super::db_gateway::{DbGateway, DbGatewayError};
use async_trait::async_trait;
use shamir_query_builder::write::dict::DictionarySnapshot;
use shamir_types::types::value::QueryValue;
use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

/// In-memory dictionary gateway for host tests.
///
/// `get`/`insert`/`query` fail (this mock serves only the dictionary
/// path); `execute` replies with [`Self::execute_reply`] when set.
/// Touch mints sequential ids starting after the largest seeded id;
/// `readonly = true` fails every touch closed (Permission → AccessDenied).
pub struct MockDictionaryGateway {
    pub repo: String,
    pub inc: [u8; 16],
    pub watermark: u64,
    pub readonly: bool,
    pub execute_reply: Option<Vec<u8>>,
    // Test fixture: first-touch mint state, never contended (§ideology
    // setup-only fallback).
    mint_state: Mutex<MintState>,
}

struct MintState {
    next_id: u64,
    pairs: Vec<(u64, String)>,
}

impl MockDictionaryGateway {
    pub fn new(repo: impl Into<String>) -> Self {
        let mut gateway = Self {
            repo: repo.into(),
            inc: [0u8; 16],
            watermark: 0,
            readonly: false,
            execute_reply: None,
            mint_state: Mutex::new(MintState {
                next_id: 1,
                pairs: Vec::new(),
            }),
        };
        gateway.inc.copy_from_slice(&[1u8; 16]);
        gateway
    }

    pub fn with_pairs(mut self, pairs: Vec<(u64, String)>) -> Self {
        self.watermark = pairs.iter().map(|(id, _)| *id).max().unwrap_or(0);
        self.mint_state = Mutex::new(MintState {
            next_id: self.watermark + 1,
            pairs,
        });
        self
    }

    /// Encode a real `DictionarySnapshot` payload with the live watermark
    /// (`next_id - 1`) and `pairs` in the provided order.
    fn encode_snapshot(
        &self,
        mint: &MintState,
        pairs: Vec<(u64, String)>,
    ) -> Result<Vec<u8>, DbGatewayError> {
        DictionarySnapshot {
            repo: self.repo.clone(),
            inc: self.inc,
            watermark: mint.next_id.saturating_sub(1),
            pairs,
        }
        .encode()
        .map_err(|e| DbGatewayError::Execution(format!("dictionary: snapshot encode error: {e}")))
    }

    /// Encoded snapshot payload, entries with id > `since` only.
    fn snapshot_payload(&self, mint: &MintState, since: u64) -> Result<Vec<u8>, DbGatewayError> {
        let pairs = mint
            .pairs
            .iter()
            .filter(|(id, _)| *id > since)
            .map(|(id, name)| (*id, name.clone()))
            .collect();
        self.encode_snapshot(mint, pairs)
    }
}

fn write_mp_str(out: &mut Vec<u8>, value: &str) {
    let bytes = value.as_bytes();
    if bytes.len() < 32 {
        out.push(0xa0 | bytes.len() as u8);
    } else if bytes.len() <= u8::MAX as usize {
        out.push(0xd9);
        out.push(bytes.len() as u8);
    } else {
        out.push(0xda);
        out.extend_from_slice(&(bytes.len() as u16).to_be_bytes());
    }
    out.extend_from_slice(bytes);
}

fn write_mp_array_header(out: &mut Vec<u8>, len: usize) {
    if len < 16 {
        out.push(0x90 | len as u8);
    } else {
        out.push(0xdc);
        out.extend_from_slice(&(len as u16).to_be_bytes());
    }
}

/// Decode the touch names blob: a msgpack array of UTF-8 strings.
fn parse_names(blob: &[u8]) -> Result<Vec<String>, DbGatewayError> {
    let value = QueryValue::from_bytes(blob)
        .map_err(|e| DbGatewayError::Execution(format!("db_touch_fields: bad names blob: {e}")))?;
    let QueryValue::List(items) = value else {
        return Err(DbGatewayError::Execution(
            "db_touch_fields: names blob is not an array".into(),
        ));
    };
    let mut names = Vec::with_capacity(items.len());
    for item in items {
        let QueryValue::Str(name) = item else {
            return Err(DbGatewayError::Execution(
                "db_touch_fields: names blob holds a non-string entry".into(),
            ));
        };
        names.push(name);
    }
    Ok(names)
}

#[async_trait]
impl DbGateway for MockDictionaryGateway {
    async fn get(
        &self,
        _repo: &str,
        _table: &str,
        _key: QueryValue,
    ) -> Result<Option<QueryValue>, DbGatewayError> {
        Err(DbGatewayError::Execution(
            "MockDictionaryGateway: get not supported".into(),
        ))
    }

    async fn insert(
        &self,
        _repo: &str,
        _table: &str,
        _doc: QueryValue,
    ) -> Result<QueryValue, DbGatewayError> {
        Err(DbGatewayError::Execution(
            "MockDictionaryGateway: insert not supported".into(),
        ))
    }

    async fn query(
        &self,
        _repo: &str,
        _table: &str,
        _filter: Option<QueryValue>,
    ) -> Result<Vec<QueryValue>, DbGatewayError> {
        Err(DbGatewayError::Execution(
            "MockDictionaryGateway: query not supported".into(),
        ))
    }

    async fn execute(&self, _request: &[u8]) -> Result<Vec<u8>, DbGatewayError> {
        self.execute_reply.clone().ok_or_else(|| {
            DbGatewayError::Execution("MockDictionaryGateway: execute not configured".into())
        })
    }

    async fn dictionary(&self, repo: &str) -> Result<Vec<u8>, DbGatewayError> {
        if repo != self.repo {
            return Err(DbGatewayError::NotFound {
                message: format!("db_dictionary: unknown repo {repo}"),
                code: None,
                source: Box::new(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    "unknown repo",
                )),
            });
        }
        let mint = self
            .mint_state
            .lock()
            .map_err(|_| DbGatewayError::Execution("dictionary: mint state poisoned".into()))?;
        self.snapshot_payload(&mint, 0)
    }

    async fn touch_fields(&self, repo: &str, names_blob: &[u8]) -> Result<Vec<u8>, DbGatewayError> {
        if repo != self.repo {
            return Err(DbGatewayError::NotFound {
                message: format!("db_touch_fields: unknown repo {repo}"),
                code: None,
                source: Box::new(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    "unknown repo",
                )),
            });
        }
        if self.readonly {
            return Err(DbGatewayError::Permission {
                message: "db_touch_fields: read-only principal".into(),
                code: None,
                source: Box::new(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "read-only principal",
                )),
            });
        }
        let names = parse_names(names_blob)?;
        let mut mint = self.mint_state.lock().map_err(|_| {
            DbGatewayError::Execution("db_touch_fields: mint state poisoned".into())
        })?;
        let mut seen = BTreeSet::new();
        let mut pairs = Vec::with_capacity(names.len());
        for name in names {
            if !seen.insert(name.clone()) {
                continue;
            }
            let existing = mint
                .pairs
                .iter()
                .find(|(_, n)| *n == name)
                .map(|(id, _)| *id);
            let id = match existing {
                Some(id) => id,
                None => {
                    let id = mint.next_id;
                    mint.next_id += 1;
                    mint.pairs.push((id, name.clone()));
                    id
                }
            };
            pairs.push((id, name));
        }
        self.encode_snapshot(&mint, pairs)
    }

    async fn refresh(&self, repo: &str, since: u64) -> Result<Vec<u8>, DbGatewayError> {
        if repo != self.repo {
            return Err(DbGatewayError::NotFound {
                message: format!("db_refresh: unknown repo {repo}"),
                code: None,
                source: Box::new(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    "unknown repo",
                )),
            });
        }
        let mint = self
            .mint_state
            .lock()
            .map_err(|_| DbGatewayError::Execution("dictionary: mint state poisoned".into()))?;
        self.snapshot_payload(&mint, since)
    }
}

/// Convenience alias matching the host-import layer's gateway slot type.
pub type SharedMockDictionaryGateway = Arc<MockDictionaryGateway>;

/// Encode `pairs` as a msgpack array-of-arrays names blob for touch calls.
pub fn names_blob(names: &[&str]) -> Vec<u8> {
    let mut out = Vec::new();
    write_mp_array_header(&mut out, names.len());
    for name in names {
        write_mp_str(&mut out, name);
    }
    out
}
