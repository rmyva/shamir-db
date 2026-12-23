use std::collections::btree_map::Entry;

use crate::api::Span;
use crate::front::{EntryKind, ExprId, ExprKind, TypeId as AstTypeId, TypeKind};
use crate::sem::types::TypeId;

use super::entry::{convert_type, error_type, expr_span, report, Checker, TopPosition};
use super::expression::{assignable, check_constant_expression, report_mismatch};

/// Resolves every named type declaration eagerly in deterministic order.
pub(in crate::sem::check) fn resolve_declarations(c: &mut Checker) {
    let declaration_ids = c.module.declarations.clone();
    for ast in declaration_ids {
        let (node_kind, node_span) = match c.module.ty(ast) {
            Some(node) => (node.kind.clone(), node.span),
            None => continue,
        };
        let name = match &node_kind {
            TypeKind::Struct { name, .. } | TypeKind::Alias { name, .. } => name.clone(),
            _ => continue,
        };
        match c.type_decls.entry(name.clone()) {
            Entry::Vacant(slot) => {
                slot.insert(ast);
            }
            Entry::Occupied(_) => report(
                c,
                "N002",
                format!("duplicate type declaration {name}"),
                node_span,
            ),
        }
    }
    let entries: Vec<(String, AstTypeId)> = c
        .type_decls
        .iter()
        .map(|(name, ast)| (name.clone(), *ast))
        .collect();
    for (name, ast) in entries {
        let (node_kind, node_span) = match c.module.ty(ast) {
            Some(node) => (node.kind.clone(), node.span),
            None => continue,
        };
        match node_kind {
            TypeKind::Struct { .. } => {
                resolve_struct(c, &name, ast, 0, node_span);
            }
            TypeKind::Alias { .. } => {
                let position = AliasUse {
                    top: TopPosition::Nested,
                    in_entry: false,
                    kind: None,
                    depth: 0,
                };
                resolve_alias(c, &name, ast, position, node_span);
            }
            _ => {}
        }
    }
}

/// Resolves one named type reference at a source use site.
pub(in crate::sem::check) fn resolve_named_type(
    c: &mut Checker,
    name: &str,
    top: TopPosition,
    in_entry: bool,
    kind: Option<EntryKind>,
    depth: u32,
    span: Span,
) -> TypeId {
    let ast = match c.type_decls.get(name).copied() {
        Some(ast) => ast,
        None => {
            report(c, "N001", format!("unresolved type name {name}"), span);
            return error_type(c);
        }
    };
    let node_kind = match c.module.ty(ast) {
        Some(node) => node.kind.clone(),
        None => return error_type(c),
    };
    match node_kind {
        TypeKind::Struct { .. } => resolve_struct(c, name, ast, depth, span),
        TypeKind::Alias { .. } => {
            let position = AliasUse {
                top,
                in_entry,
                kind,
                depth,
            };
            resolve_alias(c, name, ast, position, span)
        }
        _ => error_type(c),
    }
}

/// Resolves one struct declaration into its structural record type.
fn resolve_struct(c: &mut Checker, name: &str, ast: AstTypeId, depth: u32, span: Span) -> TypeId {
    if let Some(&ty) = c.named_types.get(name) {
        return ty;
    }
    if c.resolving_types.iter().any(|n| n.as_str() == name) {
        report(c, "T009", format!("recursive type {name}"), span);
        return error_type(c);
    }
    if depth > c.limits.max_type_depth as u32 {
        report(
            c,
            "B001",
            "type nesting exceeds the limit".to_string(),
            span,
        );
        return error_type(c);
    }
    let (field_ids, node_span) = match c.module.ty(ast) {
        Some(node) => match &node.kind {
            TypeKind::Struct { fields, .. } => (fields.clone(), node.span),
            _ => return error_type(c),
        },
        None => return error_type(c),
    };
    let cap = c.limits.max_record_fields;
    if field_ids.len() > cap {
        report(c, "B001", "too many record fields".to_string(), node_span);
    }
    c.resolving_types.push(name.to_string());
    let mut fields: Vec<(String, TypeId)> = Vec::new();
    let mut defaults: Vec<(String, ExprId)> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for field_id in field_ids {
        let (field_name, field_ty_ast, field_default, field_span) =
            match c.module.type_field(field_id) {
                Some(field) => (field.name.clone(), field.ty, field.default, field.span),
                None => continue,
            };
        if seen.contains(&field_name) {
            report(
                c,
                "N002",
                format!("duplicate record field {field_name}"),
                field_span,
            );
            continue;
        }
        seen.push(field_name.clone());
        if fields.len() >= cap {
            continue;
        }
        let field_ty = convert_type(
            c,
            field_ty_ast,
            TopPosition::Field,
            false,
            None,
            depth.saturating_add(1),
        );
        fields.push((field_name.clone(), field_ty));
        if let Some(default_expr) = field_default {
            validate_default(c, &field_name, field_ty, default_expr);
            defaults.push((field_name, default_expr));
        }
    }
    let ty = c.types.intern_record(fields);
    if !defaults.is_empty() {
        c.types.set_record_defaults(ty, defaults);
    }
    c.resolving_types.pop();
    c.named_types.insert(name.to_string(), ty);
    if let Some(slot) = c.type_map.get_mut(ast.0 as usize) {
        *slot = Some(ty);
    }
    ty
}

/// Where an alias is used: the position data `convert_type` needs.
struct AliasUse {
    top: TopPosition,
    in_entry: bool,
    kind: Option<EntryKind>,
    depth: u32,
}

/// Expands one transparent type alias at its use position.
fn resolve_alias(
    c: &mut Checker,
    name: &str,
    ast: AstTypeId,
    position: AliasUse,
    span: Span,
) -> TypeId {
    let AliasUse {
        top,
        in_entry,
        kind,
        depth,
    } = position;
    if c.resolving_types.iter().any(|n| n.as_str() == name) {
        report(c, "T009", format!("recursive type alias {name}"), span);
        return error_type(c);
    }
    if depth > c.limits.max_type_depth as u32 {
        report(
            c,
            "B001",
            "type nesting exceeds the limit".to_string(),
            span,
        );
        return error_type(c);
    }
    let target = match c.module.ty(ast) {
        Some(node) => match &node.kind {
            TypeKind::Alias { target, .. } => *target,
            _ => return error_type(c),
        },
        None => return error_type(c),
    };
    c.resolving_types.push(name.to_string());
    let id = convert_type(c, target, top, in_entry, kind, depth);
    c.resolving_types.pop();
    id
}

/// Validates one field default expression against its declared field type.
fn validate_default(c: &mut Checker, field_name: &str, field_ty: TypeId, expr: ExprId) {
    if !is_constant_literal(c.module, expr, 0) {
        report(
            c,
            "T001",
            format!("default for field {field_name} must be a compile-time literal"),
            expr_span(c, expr),
        );
        return;
    }
    let actual = check_constant_expression(c, Some(field_ty), expr);
    if !c.types.is_error(field_ty) && !c.types.is_error(actual) && !assignable(c, field_ty, actual)
    {
        let context = format!("default for field {field_name}");
        report_mismatch(c, field_ty, actual, expr, expr_span(c, expr), &context);
    }
}

/// True iff the expression is a compile-time literal aggregate.
fn is_constant_literal(module: &crate::front::Module, id: ExprId, depth: u32) -> bool {
    if depth > 64 {
        return false;
    }
    let Some(expr) = module.expression(id) else {
        return false;
    };
    let next = depth.saturating_add(1);
    match &expr.kind {
        ExprKind::Integer { .. }
        | ExprKind::Float(_)
        | ExprKind::String(_)
        | ExprKind::Bytes(_)
        | ExprKind::Boolean(_)
        | ExprKind::Null => true,
        ExprKind::Group(inner) => is_constant_literal(module, *inner, next),
        ExprKind::Unary { operand, .. } => is_constant_literal(module, *operand, next),
        ExprKind::List(items) => items
            .iter()
            .all(|item| is_constant_literal(module, *item, next)),
        ExprKind::Record(fields) => fields.iter().all(|field_id| {
            module
                .value_field(*field_id)
                .is_some_and(|field| is_constant_literal(module, field.value, next))
        }),
        _ => false,
    }
}
