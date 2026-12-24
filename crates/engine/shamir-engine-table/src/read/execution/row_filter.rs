//! A `where` filter compiled for the rows of this table.

use std::sync::Arc;

use shamir_engine_query::query::filter::eval::{compile_filter, FilterNode};
use shamir_engine_query::query::filter::Filter;
use shamir_storage::error::DbResult;

use crate::table_manager::TableManager;

impl TableManager {
    /// Compile `filter` for row-by-row evaluation. `fts` on a field with a
    /// text index compares words as that index does, so every command picks
    /// the rows an index read would.
    pub(crate) async fn compile_row_filter(&self, filter: &Filter) -> DbResult<FilterNode> {
        let interner = self.interner().get().await?;
        let mut node = compile_filter(filter, interner);
        if self.index2_registry().is_empty() {
            return Ok(node);
        }
        let mut indexes = Vec::new();
        for path in node.text_search_fields() {
            // Unavailable (being dropped): literal, as an index read falls back.
            let lease = self
                .index2_registry()
                .lease_by_field_and_kind(&path, "fts")
                .await;
            if let Ok(Some(lease)) = lease {
                indexes.push((path, lease.backend));
            }
        }
        node.use_text_indexes(&|path| {
            indexes
                .iter()
                .find(|(of, _)| of == path)
                .map(|(_, index)| Arc::clone(index))
        })?;
        Ok(node)
    }

    /// [`Self::compile_row_filter`] of an optional filter.
    pub(crate) async fn compile_row_filter_opt(
        &self,
        filter: Option<&Filter>,
    ) -> DbResult<Option<FilterNode>> {
        match filter {
            Some(filter) => self.compile_row_filter(filter).await.map(Some),
            None => Ok(None),
        }
    }
}
