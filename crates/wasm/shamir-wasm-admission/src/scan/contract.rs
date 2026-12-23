use crate::abi::{
    EXPORT_ALLOC, EXPORT_CALL, EXPORT_MEMORY, IMPORT_CALL_CHECKED, IMPORT_DB_DICTIONARY,
    IMPORT_DB_REFRESH, IMPORT_DB_TOUCH_FIELDS, IMPORT_SCALAR_CALL,
};
use crate::types::AdmissionError;
use wasmparser::{ExternalKind, FuncType, ValType};

/// One export as `(name, kind, index)`.
pub(super) type ExportEntry = (String, ExternalKind, u32);

fn kind_name(kind: ExternalKind) -> &'static str {
    match kind {
        ExternalKind::Func | ExternalKind::FuncExact => "func",
        ExternalKind::Table => "table",
        ExternalKind::Memory => "memory",
        ExternalKind::Global => "global",
        ExternalKind::Tag => "tag",
    }
}

fn render_types(types: &[ValType]) -> String {
    types
        .iter()
        .map(ValType::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

fn render_signature(ty: &FuncType) -> String {
    let results = ty.results();
    let rendered = render_types(results);
    match results {
        [_] => format!("({}) -> {rendered}", render_types(ty.params())),
        _ => format!("({}) -> ({rendered})", render_types(ty.params())),
    }
}

fn find<'e>(exports: &'e [ExportEntry], name: &str) -> Option<&'e ExportEntry> {
    exports.iter().find(|(n, _, _)| n == name)
}

fn check_func_export(
    exports: &[ExportEntry],
    func_type_indices: &[u32],
    types: &[FuncType],
    name: &'static str,
    (params, results): (&[ValType], &[ValType]),
    expected: &'static str,
) -> Result<(), AdmissionError> {
    let &(_, kind, index) = find(exports, name).ok_or(AdmissionError::MissingExport { name })?;
    if !matches!(kind, ExternalKind::Func | ExternalKind::FuncExact) {
        return Err(AdmissionError::WrongExportKind {
            name,
            expected: "func",
            found: kind_name(kind).to_string(),
        });
    }
    let ty = usize::try_from(index)
        .ok()
        .and_then(|i| func_type_indices.get(i))
        .and_then(|&t| usize::try_from(t).ok())
        .and_then(|t| types.get(t))
        .ok_or_else(|| {
            AdmissionError::Validation(format!("export `{name}` refers to an unknown function"))
        })?;
    if ty.params() != params || ty.results() != results {
        return Err(AdmissionError::WrongExportType {
            name,
            expected,
            found: render_signature(ty),
        });
    }
    Ok(())
}

/// Checks the guest entrypoint contract: `memory`, `shamir_alloc: (i32) -> i32`
/// and `shamir_call: (i32, i32) -> i64`, in that order.
pub(super) fn check_contract(
    exports: &[ExportEntry],
    func_type_indices: &[u32],
    types: &[FuncType],
) -> Result<(), AdmissionError> {
    let &(_, kind, _) = find(exports, EXPORT_MEMORY).ok_or(AdmissionError::MissingExport {
        name: EXPORT_MEMORY,
    })?;
    if kind != ExternalKind::Memory {
        return Err(AdmissionError::WrongExportKind {
            name: EXPORT_MEMORY,
            expected: "memory",
            found: kind_name(kind).to_string(),
        });
    }
    check_func_export(
        exports,
        func_type_indices,
        types,
        EXPORT_ALLOC,
        (&[ValType::I32], &[ValType::I32]),
        "(i32) -> i32",
    )?;
    check_func_export(
        exports,
        func_type_indices,
        types,
        EXPORT_CALL,
        (&[ValType::I32, ValType::I32], &[ValType::I64]),
        "(i32, i32) -> i64",
    )
}

/// Verifies the exact `call_checked` host import ABI.
pub(crate) fn check_checked_call_import(
    type_index: u32,
    types: &[FuncType],
) -> Result<(), AdmissionError> {
    let expected_params = [ValType::I32; 6];
    let expected_results = [ValType::I64];
    check_import_signature(
        IMPORT_CALL_CHECKED,
        type_index,
        types,
        &expected_params,
        &expected_results,
        "(i32, i32, i32, i32, i32, i32) -> i64",
    )
}

fn check_import_signature(
    name: &'static str,
    type_index: u32,
    types: &[FuncType],
    expected_params: &[ValType],
    expected_results: &[ValType],
    expected: &'static str,
) -> Result<(), AdmissionError> {
    let found = usize::try_from(type_index)
        .ok()
        .and_then(|index| types.get(index))
        .ok_or_else(|| AdmissionError::Validation(format!("`{name}` has unknown type index")))?;
    if found.params() != expected_params || found.results() != expected_results {
        return Err(AdmissionError::WrongImportType {
            module: "shamir_host",
            name,
            expected,
            found: render_signature(found),
        });
    }
    Ok(())
}

/// Verifies the exact `scalar_call` host import ABI.
pub(crate) fn check_scalar_call_import(
    type_index: u32,
    types: &[FuncType],
) -> Result<(), AdmissionError> {
    check_import_signature(
        IMPORT_SCALAR_CALL,
        type_index,
        types,
        &[ValType::I32; 4],
        &[ValType::I64],
        "(i32, i32, i32, i32) -> i64",
    )
}

/// Verifies the exact memory-ABI signature of a dictionary import
/// (design `field-id-wasm-guest.md` §2). Non-dictionary names pass.
pub(crate) fn check_dictionary_import(
    module: &str,
    name: &str,
    type_index: u32,
    types: &[FuncType],
) -> Result<(), AdmissionError> {
    if module != "shamir_host" {
        return Ok(());
    }
    let expected_results = [ValType::I64];
    match name {
        n if n == IMPORT_DB_DICTIONARY => check_import_signature(
            IMPORT_DB_DICTIONARY,
            type_index,
            types,
            &[ValType::I32, ValType::I32],
            &expected_results,
            "(i32, i32) -> i64",
        ),
        n if n == IMPORT_DB_TOUCH_FIELDS => check_import_signature(
            IMPORT_DB_TOUCH_FIELDS,
            type_index,
            types,
            &[ValType::I32, ValType::I32, ValType::I32, ValType::I32],
            &expected_results,
            "(i32, i32, i32, i32) -> i64",
        ),
        n if n == IMPORT_DB_REFRESH => check_import_signature(
            IMPORT_DB_REFRESH,
            type_index,
            types,
            &[ValType::I64, ValType::I32, ValType::I32],
            &expected_results,
            "(i64, i32, i32) -> i64",
        ),
        _ => Ok(()),
    }
}
