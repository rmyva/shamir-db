//! Build an `IndexBackend` from an `IndexDescriptor` + `info_store`.
//!
//! Shared by `TableManager::create` (reopen path).

use crate::backend::IndexBackend;
use crate::descriptor::IndexDescriptor;
use crate::kind::IndexKind;
use crate::vector::hnsw_adapter::{HnswAdapter, HnswConfig};
use shamir_storage::types::Store;
use std::sync::Arc;

pub fn build_index2_backend(
    desc: IndexDescriptor,
    info_store: &Arc<dyn Store>,
) -> Arc<dyn IndexBackend> {
    build_index2_backend_with_resolver(desc, info_store, None)
}

/// Build an index backend, optionally with a scalar resolver for
/// `IndexExpr::Scalar` variants (user-registered trusted_pure scalars).
pub fn build_index2_backend_with_resolver(
    desc: IndexDescriptor,
    info_store: &Arc<dyn Store>,
    resolver: Option<shamir_funclib::scalar_resolver::ScalarResolver>,
) -> Arc<dyn IndexBackend> {
    let first_path = desc.paths.first().cloned().unwrap_or_default();
    match desc.kind.clone() {
        crate::kind::IndexKind::Fts { .. } => {
            Arc::new(crate::fts_ranked_backend::FtsRankedBackend::new(
                desc,
                first_path,
                Arc::clone(info_store),
            ))
        }
        crate::kind::IndexKind::Functional(cfg) => {
            if let Some(r) = resolver {
                Arc::new(crate::functional_backend::FunctionalBackend::with_resolver(
                    desc,
                    cfg.expr.clone(),
                    Arc::clone(info_store),
                    r,
                ))
            } else {
                Arc::new(crate::functional_backend::FunctionalBackend::new(
                    desc,
                    cfg.expr.clone(),
                    Arc::clone(info_store),
                ))
            }
        }
        IndexKind::Vector(cfg) => {
            let (m, ef_construction) = match &cfg.backend {
                crate::kind::VectorBackendRef::InProcessHnsw { m, ef_construct } => {
                    (*m as usize, *ef_construct as usize)
                }
            };
            let adapter = Arc::new(HnswAdapter::new_with_quantization(
                cfg.dim,
                cfg.metric,
                HnswConfig {
                    max_elements: 100_000,
                    m,
                    ef_construction,
                    ef_search: 50,
                    ..Default::default()
                },
                cfg.quantization,
            ));
            Arc::new(crate::vector::VectorBackend::new(
                desc,
                first_path,
                adapter,
                Some(Arc::clone(info_store)),
            ))
        }
        crate::kind::IndexKind::Btree { .. } => {
            unreachable!("Btree indexes are handled by the base_index index manager")
        }
    }
}
