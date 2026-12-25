use shamir_lang::{compile, CompileError, CompileOptions, Stage};
use shamir_wasm_admission::{admit_module, AdmissionPolicy};

/// `compile`: no panic, and a compiled module is admitted.
pub fn check(data: &[u8]) -> bool {
    let source = String::from_utf8_lossy(data);
    let options = CompileOptions {
        stage: Stage::Procedures,
        ..CompileOptions::default()
    };
    match compile(&source, &options) {
        Ok(module) => {
            admit_module(&module.wasm, &AdmissionPolicy::Admission(options.admission))
                .expect("a compiled module is admitted");
            true
        }
        Err(error @ (CompileError::Admission(_) | CompileError::InternalInvariant(_))) => {
            panic!("compiler bug: {error}")
        }
        Err(_) => false,
    }
}
