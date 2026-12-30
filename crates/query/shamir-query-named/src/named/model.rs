//! Request value and dictionary handles.

use crate::NamedError;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

/// Per-repository dictionary material supplied by the caller. This crate never
/// loads, refreshes, or registers dictionary entries.
#[derive(Debug, Clone, Default)]
pub struct Names {
    pub repos: BTreeMap<String, RepoNames>,
}

#[derive(Debug, Clone, Default)]
pub struct RepoNames {
    pub incarnation: Option<[u8; 16]>,
    pub fields: BTreeMap<String, u64>,
}

impl Names {
    pub fn insert_repo(
        &mut self,
        repo: impl Into<String>,
        incarnation: [u8; 16],
        fields: BTreeMap<String, u64>,
    ) {
        self.repos.insert(
            repo.into(),
            RepoNames {
                incarnation: Some(incarnation),
                fields,
            },
        );
    }

    pub fn field(&self, repo: &str, name: &str) -> Option<u64> {
        self.repos.get(repo)?.fields.get(name).copied()
    }
}

/// Requested spellings grouped by repo, with use-site intent retained.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Wanted {
    pub read: BTreeSet<String>,
    pub write: BTreeSet<String>,
}

/// Strictly parsed and structurally validated named DbRequest.
#[derive(Debug, Clone)]
pub struct NamedRequest {
    pub(crate) op: String,
    pub(crate) body: Value,
}

impl NamedRequest {
    pub fn op(&self) -> &str {
        &self.op
    }
    pub fn wanted(&self) -> Result<BTreeMap<String, Wanted>, NamedError> {
        super::wanted::wanted(self)
    }
    pub fn encode(&self, names: &Names) -> Result<Vec<u8>, NamedError> {
        super::encode::encode(self, names)
    }
}
