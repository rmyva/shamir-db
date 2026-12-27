//! FTS (Full-Text Search) index backend — MVP without BM25.
//!
//! Tokenizes text fields, stores per-token postings via type-tagged
//! keys. Supports AND/OR queries. Update uses token-set diff to
//! minimize I/O.

use crate::backend::{FtsMode, IndexBackend, IndexError, IndexQuery, IndexResult};
use crate::descriptor::IndexDescriptor;
use crate::fts::query_words::join_query_words;
use crate::persistence::sweep_index2_postings_by_id;
use crate::posting_layout::{build_posting_key, type_tag, PostingKeyRef};
use crate::tokenizer::{self, token_identity, TokenizerEnum, WhitespaceTokenizer};
use crate::write_ops::IndexWriteOp;
use async_trait::async_trait;
use bytes::Bytes;
use futures::StreamExt;
use shamir_collections::TFxSet;
use shamir_storage::types::Store;
use shamir_types::core::interner::InternerKey;
use shamir_types::record_view::RecordRef;
use shamir_types::types::record_id::RecordId;
use smallvec::SmallVec;
use std::collections::BTreeSet;
use std::sync::Arc;

pub struct FtsBackend {
    descriptor: IndexDescriptor,
    field_path: Vec<u64>,
    tokenizer: TokenizerEnum,
    store: Arc<dyn Store>,
}

impl FtsBackend {
    pub fn new(descriptor: IndexDescriptor, field_path: Vec<u64>, store: Arc<dyn Store>) -> Self {
        let tokenizer = match &descriptor.kind {
            crate::kind::IndexKind::Fts { tokenizer: tk, .. } => tokenizer::build_tokenizer(tk),
            _ => TokenizerEnum::Whitespace(WhitespaceTokenizer),
        };
        Self {
            descriptor,
            field_path,
            tokenizer,
            store,
        }
    }

    pub fn with_tokenizer(
        descriptor: IndexDescriptor,
        field_path: Vec<u64>,
        tokenizer: TokenizerEnum,
        store: Arc<dyn Store>,
    ) -> Self {
        Self {
            descriptor,
            field_path,
            tokenizer,
            store,
        }
    }

    /// Resolve `self.field_path` to its interned-key form. The path is
    /// stored as `Vec<u64>` (raw interner ids); `str_at` needs
    /// `&[InternerKey]`. Built fresh per call — cheap (typical paths are
    /// 1-2 segments, stack-allocated via `SmallVec<[InternerKey; 4]>`).
    fn ipath(&self) -> SmallVec<[InternerKey; 4]> {
        self.field_path
            .iter()
            .map(|&id| InternerKey::new(id))
            .collect()
    }

    fn tokenize_record(&self, rec: &dyn RecordRef) -> TFxSet<Vec<u8>> {
        let ipath = self.ipath();
        match rec.str_at(&ipath) {
            Some(text) => {
                let mut identities = TFxSet::default();
                self.tokenizer.for_each_token_identity(text, |identity| {
                    if !identities.contains(identity) {
                        identities.insert(identity.to_vec());
                    }
                });
                identities
            }
            None => TFxSet::default(),
        }
    }

    fn try_tokenize_record(&self, rec: &dyn RecordRef) -> Result<TFxSet<Vec<u8>>, IndexError> {
        let ipath = self.ipath();
        match rec.str_at(&ipath) {
            Some(text) => {
                let (frequencies, _) = self
                    .tokenizer
                    .try_token_frequencies_with(text, token_identity)?;
                Ok(frequencies.into_keys().collect())
            }
            None => Ok(TFxSet::default()),
        }
    }

    fn posting_key_for_token(&self, canonical: &[u8], rid: &RecordId) -> Vec<u8> {
        let identity = crate::model::identity::identity_bytes::identity_bytes(canonical);
        build_posting_key(self.descriptor.id, type_tag::FTS_V2, &identity, rid)
    }

    fn prefix_for_token(&self, canonical: &[u8]) -> Vec<u8> {
        let identity = crate::model::identity::identity_bytes::identity_bytes(canonical);
        let mut prefix = Vec::with_capacity(5 + identity.len());
        prefix.extend_from_slice(&self.descriptor.id.to_le_bytes());
        prefix.push(type_tag::FTS_V2);
        prefix.extend_from_slice(&identity);
        prefix
    }

    async fn scan_token_postings(
        &self,
        canonical: &[u8],
    ) -> Result<BTreeSet<RecordId>, IndexError> {
        let prefix = self.prefix_for_token(canonical);
        let identity = crate::model::identity::identity_bytes::identity_bytes(canonical);
        let mut stream = self
            .store
            .scan_prefix_stream(Bytes::from(prefix.clone()), 1024);
        let mut rids = BTreeSet::new();
        while let Some(batch_result) = stream.next().await {
            let batch = batch_result.map_err(IndexError::from)?;
            for (key_bytes, value_bytes) in batch {
                if let Some(pk) = PostingKeyRef::decode(&key_bytes) {
                    if pk.index_id == self.descriptor.id
                        && pk.type_tag == type_tag::FTS_V2
                        && pk.value_bytes == identity
                        && if canonical.len() > crate::model::identity::identity_bytes::INLINE_MAX {
                            value_bytes.as_ref() == canonical
                        } else {
                            value_bytes.is_empty()
                        }
                    {
                        rids.insert(pk.record_id_owned());
                    }
                }
            }
        }
        Ok(rids)
    }
}

#[async_trait]
impl IndexBackend for FtsBackend {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn descriptor(&self) -> &IndexDescriptor {
        &self.descriptor
    }

    fn tokenize_query(&self, query: &str) -> Result<Vec<Vec<u8>>, IndexError> {
        Ok(self
            .tokenizer
            .try_tokenize(query)?
            .iter()
            .map(|t| token_identity(t))
            .collect())
    }

    async fn plan_insert(
        &self,
        rid: RecordId,
        rec: &(dyn RecordRef + Sync + '_),
    ) -> Result<Vec<IndexWriteOp>, IndexError> {
        let tokens = self.try_tokenize_record(rec)?;
        let provenance = crate::write_ops::index2_provenance(&self.descriptor);
        let mut ops = Vec::with_capacity(tokens.len());
        for identity in tokens {
            let key = self.posting_key_for_token(&identity, &rid);
            ops.push(IndexWriteOp::SetPosting {
                key: Bytes::from(key),
                value: Bytes::from(
                    if identity.len() > crate::model::identity::identity_bytes::INLINE_MAX {
                        identity.clone()
                    } else {
                        Vec::new()
                    },
                ),
                provenance,
            });
        }
        Ok(ops)
    }

    async fn plan_update(
        &self,
        rid: RecordId,
        old: &(dyn RecordRef + Sync + '_),
        new: &(dyn RecordRef + Sync + '_),
    ) -> Result<Vec<IndexWriteOp>, IndexError> {
        let old_tokens = self.tokenize_record(old);
        let new_tokens = self.try_tokenize_record(new)?;
        let provenance = crate::write_ops::index2_provenance(&self.descriptor);
        let mut ops = Vec::new();
        // Remove tokens that disappeared.
        for th in old_tokens.difference(&new_tokens) {
            let key = self.posting_key_for_token(th, &rid);
            ops.push(IndexWriteOp::RemovePosting {
                key: Bytes::from(key),
                provenance,
                owner: None,
            });
        }
        // Add tokens that appeared.
        for identity in new_tokens.difference(&old_tokens) {
            let key = self.posting_key_for_token(identity, &rid);
            ops.push(IndexWriteOp::SetPosting {
                key: Bytes::from(key),
                value: Bytes::from(
                    if identity.len() > crate::model::identity::identity_bytes::INLINE_MAX {
                        identity.clone()
                    } else {
                        Vec::new()
                    },
                ),
                provenance,
            });
        }
        Ok(ops)
    }

    async fn plan_delete(
        &self,
        rid: RecordId,
        rec: &(dyn RecordRef + Sync + '_),
    ) -> Result<Vec<IndexWriteOp>, IndexError> {
        let tokens = self.tokenize_record(rec);
        let provenance = crate::write_ops::index2_provenance(&self.descriptor);
        let mut ops = Vec::with_capacity(tokens.len());
        for identity in tokens {
            let key = self.posting_key_for_token(&identity, &rid);
            ops.push(IndexWriteOp::RemovePosting {
                key: Bytes::from(key),
                provenance,
                owner: None,
            });
        }
        Ok(ops)
    }

    async fn lookup(&self, query: IndexQuery) -> Result<IndexResult, IndexError> {
        match query {
            IndexQuery::Fts { tokens, mode, .. } => {
                if tokens.is_empty() {
                    return Ok(IndexResult::Set(BTreeSet::new()));
                }
                let mut sets: Vec<BTreeSet<RecordId>> = Vec::new();
                for (word, _) in join_query_words(&tokens)? {
                    sets.push(self.scan_token_postings(word).await?);
                }
                let result = match mode {
                    FtsMode::AndAll => {
                        let mut iter = sets.into_iter();
                        let first = iter.next().unwrap();
                        iter.fold(first, |acc, s| &acc & &s)
                    }
                    FtsMode::OrAny => {
                        let mut union = BTreeSet::new();
                        for s in sets {
                            union.extend(s);
                        }
                        union
                    }
                };
                Ok(IndexResult::Set(result))
            }
            _ => Err(IndexError::Backend(
                "FtsBackend only supports Fts queries".into(),
            )),
        }
    }

    async fn rebuild(&self, _source: Arc<dyn Store>) -> Result<(), IndexError> {
        // FtsBackend has no in-memory state — postings live entirely in
        // the info_store. Nothing to rebuild.
        Ok(())
    }

    async fn drop_all(&self) -> Result<(), IndexError> {
        Ok(sweep_index2_postings_by_id(self.descriptor.id, &self.store).await?)
    }
}
