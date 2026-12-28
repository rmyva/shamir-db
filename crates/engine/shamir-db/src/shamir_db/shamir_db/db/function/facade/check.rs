use crate::access::{Action, Actor, ResourcePath};
use crate::shamir_db::shamir_db::{FunctionSource, ShamirDb};
use crate::{DbError, DbResult};
use shamir_engine::function::{
    check_module, AdmissionPolicy, CompileOptions, ModuleReport, ShamirStage, TierMode, WasmLimits,
};
use shamir_types::core::own_frame::on_heap;

impl ShamirDb {
    /// Dry-run a function creation as the system actor.
    pub async fn check_function(
        &self,
        source: FunctionSource<'_>,
        optimize: TierMode,
    ) -> DbResult<ModuleReport> {
        self.check_function_as(Actor::System, source, optimize)
            .await
    }

    /// Admit and compile `source` exactly as create would, persisting and
    /// registering nothing.
    pub async fn check_function_as(
        &self,
        actor: Actor,
        source: FunctionSource<'_>,
        optimize: TierMode,
    ) -> DbResult<ModuleReport> {
        self.authorize_access(&actor, &ResourcePath::FunctionNamespace, Action::Create)
            .await
            .map_err(|e| DbError::Function(e.to_string()))?;
        match source {
            FunctionSource::Shamir(src) => {
                // Route shamir through the check-only service path so the
                // source compiles exactly once; materialize would compile it
                // again from bytes. Nothing is persisted.
                self.authorize_shamir_source(src, &actor).await?;
                let mut options = CompileOptions {
                    stage: ShamirStage::Procedures,
                    ..CompileOptions::default()
                };
                // The snapshot is taken under the already-held gate permit,
                // so the signatures and the compile that uses them share one
                // permit slot. The gate bounds concurrency; it does not make
                // the snapshot exclusive over catalogue writes.
                let permit = on_heap(|| self.wasm_engine.clone().acquire_compile_permit())
                    .await
                    .map_err(|e| DbError::Function(e.to_string()))?;
                options.callable_catalog =
                    on_heap(|| self.callable_catalog_snapshot(&actor, src)).await?;
                on_heap(|| {
                    permit.check_shamir_source(
                        src.to_string(),
                        options,
                        WasmLimits::default(),
                        optimize,
                    )
                })
                .await
                .map_err(|e| DbError::Function(e.to_string()))
            }
            other => {
                let (bytes, _, _, _, _, _) =
                    on_heap(|| self.materialize_function_source(other, &actor, optimize)).await?;
                on_heap(|| {
                    check_module(
                        self.wasm_engine.clone(),
                        &bytes,
                        AdmissionPolicy::Admission(*self.wasm_engine.admission_limits()),
                        optimize,
                    )
                })
                .await
                .map_err(|e| DbError::Function(e.to_string()))
            }
        }
    }
}
