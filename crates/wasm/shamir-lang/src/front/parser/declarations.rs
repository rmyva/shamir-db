use crate::api::Diagnostic;
use crate::front::{Keyword, Operator, Punctuation, TokenKind};

use super::super::ast::{EntryKind, Function, Parameter, Type, TypeField, TypeFieldId, TypeKind};
use super::parse::{join_span, Parser};

/// True when the current tokens begin a module-level struct declaration.
pub(super) fn starts_struct_declaration(parser: &Parser<'_>) -> bool {
    let is_head = match parser.current().map(|token| &token.kind) {
        Some(TokenKind::Identifier(name)) => name.as_str() == "struct",
        _ => false,
    };
    is_head
        && matches!(
            parser.peek(1).map(|token| &token.kind),
            Some(TokenKind::Identifier(_))
        )
        && matches!(
            parser.peek(2).map(|token| &token.kind),
            Some(TokenKind::Punctuation(Punctuation::LeftBrace))
        )
}

/// True when the current tokens begin a module-level alias declaration.
pub(super) fn starts_alias_declaration(parser: &Parser<'_>) -> bool {
    let is_head = match parser.current().map(|token| &token.kind) {
        Some(TokenKind::Identifier(name)) => name.as_str() == "type",
        _ => false,
    };
    is_head
        && matches!(
            parser.peek(1).map(|token| &token.kind),
            Some(TokenKind::Identifier(_))
        )
        && matches!(
            parser.peek(2).map(|token| &token.kind),
            Some(TokenKind::Operator(Operator::Assign))
        )
}

/// Parses `struct IDENT { field: type [= expression]; ... };`.
pub(super) fn parse_struct_declaration(parser: &mut Parser<'_>) -> Result<(), Diagnostic> {
    let start = parser.current_span();
    parser.reserve_type(start)?;
    parser.advance()?;
    let (name, _) = parser.identifier()?;
    parser.expect_punctuation(Punctuation::LeftBrace, "'{'")?;
    parser.enter(start)?;
    let result = parse_struct_fields(parser);
    parser.leave();
    let fields = result?;
    parser.expect_punctuation(Punctuation::Semicolon, "';'")?;
    let span = join_span(start, parser.previous_span());
    let field_depth = fields
        .iter()
        .filter_map(|id| parser.module.type_field(*id).map(|field| field.depth))
        .max()
        .unwrap_or(0);
    let depth = field_depth.saturating_add(1);
    let id = parser.add_reserved_type(Type {
        kind: TypeKind::Struct { name, fields },
        span,
        depth,
    })?;
    parser.module.declarations.push(id);
    Ok(())
}

fn parse_struct_fields(parser: &mut Parser<'_>) -> Result<Vec<TypeFieldId>, Diagnostic> {
    let mut field_ids = Vec::new();
    if parser.take_punctuation(Punctuation::RightBrace)? {
        return Ok(field_ids);
    }
    loop {
        if field_ids.len() >= parser.limits.max_record_fields {
            return Err(parser.bound_error(
                "record field count",
                parser.limits.max_record_fields,
                parser.current_span(),
            ));
        }
        let field_start = parser.current_span();
        parser.reserve_record_field(field_start)?;
        let (name, name_span) = parser.identifier()?;
        parser.expect_punctuation(Punctuation::Colon, "':'")?;
        let ty = parser.parse_type()?;
        let default = if parser.take_operator(Operator::Assign)? {
            Some(parser.parse_expression()?)
        } else {
            None
        };
        parser.expect_punctuation(Punctuation::Semicolon, "';'")?;
        let type_depth = parser.module.ty(ty).map_or(1, |node| node.depth);
        let default_depth = default
            .and_then(|id| parser.module.expression(id))
            .map_or(0, |node| node.depth);
        let field_depth = type_depth.max(default_depth).saturating_add(1);
        let field = TypeField {
            name,
            ty,
            span: join_span(name_span, parser.previous_span()),
            depth: field_depth,
            default,
        };
        field_ids.push(parser.add_type_field(field)?);
        if parser.take_punctuation(Punctuation::RightBrace)? {
            break;
        }
    }
    Ok(field_ids)
}

/// Parses `type IDENT = type ;`.
pub(super) fn parse_alias_declaration(parser: &mut Parser<'_>) -> Result<(), Diagnostic> {
    let start = parser.current_span();
    parser.reserve_type(start)?;
    parser.advance()?;
    let (name, _) = parser.identifier()?;
    parser.expect_operator(Operator::Assign, "'='")?;
    let target = parser.parse_type()?;
    parser.expect_punctuation(Punctuation::Semicolon, "';'")?;
    let span = join_span(start, parser.previous_span());
    let depth = parser
        .module
        .ty(target)
        .map_or(1, |node| node.depth)
        .saturating_add(1);
    let id = parser.add_reserved_type(Type {
        kind: TypeKind::Alias { name, target },
        span,
        depth,
    })?;
    parser.module.declarations.push(id);
    Ok(())
}

/// Parses a function declaration and requires entry annotations to be unique.
pub(super) fn parse_function(parser: &mut Parser<'_>) -> Result<(), Diagnostic> {
    let start = parser.current_span();
    let local_scope = parser.locals;
    parser.reserve_function_node(start)?;
    let entry_kind = if matches!(
        parser.current().map(|token| &token.kind),
        Some(TokenKind::AnnotationEntry)
    ) {
        let annotation = parser.advance()?.span;
        if let Some(first) = parser.entry_span {
            return Err(Diagnostic::new(
                "P002",
                "module has more than one @entry declaration",
                annotation,
            )
            .with_related(first, "first @entry declaration"));
        }
        let kind = match parser.current().map(|token| &token.kind) {
            Some(TokenKind::Keyword(Keyword::Scalar)) => EntryKind::Scalar,
            Some(TokenKind::Keyword(Keyword::Validator)) => EntryKind::Validator,
            Some(TokenKind::Keyword(Keyword::Procedure)) => EntryKind::Procedure,
            _ => return Err(parser.expected("scalar, validator, or procedure")),
        };
        parser.advance()?;
        parser.entry_span = Some(annotation);
        Some(kind)
    } else if parser.take_keyword(Keyword::Fn)? {
        None
    } else if matches!(
        parser.current().map(|token| &token.kind),
        Some(TokenKind::Keyword(
            Keyword::Scalar | Keyword::Validator | Keyword::Procedure
        ))
    ) {
        return Err(Diagnostic::new(
            "P002",
            "unmarked declaration; expected fn or @entry",
            parser.current_span(),
        ));
    } else {
        return Err(parser.expected("fn or @entry"));
    };
    let (name, _) = parser.identifier()?;
    parser.expect_punctuation(Punctuation::LeftParen, "'('")?;
    parser.enter(parser.previous_span())?;
    let parameters = parse_parameters(parser)?;
    parser.expect_punctuation(Punctuation::RightParen, "')'")?;
    parser.leave();
    parser.expect_operator(Operator::Arrow, "'->'")?;
    let return_type = parser.parse_type()?;
    parser.locals = 0;
    let body = parser.parse_block()?;
    parser.locals = local_scope;
    let end = parser.previous_span();
    let mut depth = parser.module.statement(body).map_or(1, |node| node.depth);
    depth = depth.max(parser.module.ty(return_type).map_or(1, |node| node.depth));
    for parameter in &parameters {
        depth = depth.max(
            parser
                .module
                .parameter(*parameter)
                .map_or(1, |node| node.depth),
        );
    }
    depth = depth.saturating_add(1);
    parser.add_function(Function {
        name,
        entry_kind,
        parameters,
        return_type,
        body,
        span: join_span(start, end),
        depth,
    })
}

fn parse_parameters(
    parser: &mut Parser<'_>,
) -> Result<Vec<super::super::ast::ParameterId>, Diagnostic> {
    let mut parameters = Vec::new();
    if matches!(
        parser.current().map(|token| &token.kind),
        Some(TokenKind::Punctuation(Punctuation::RightParen))
    ) {
        return Ok(parameters);
    }
    loop {
        if parameters.len() >= parser.limits.max_parameters {
            return Err(parser.bound_error(
                "parameter count",
                parser.limits.max_parameters,
                parser.current_span(),
            ));
        }
        parser.reserve_parameter(parser.current_span())?;
        let (name, span) = parser.identifier()?;
        parser.expect_punctuation(Punctuation::Colon, "':'")?;
        let ty = parser.parse_type()?;
        let parameter_span = join_span(span, parser.previous_span());
        let parameter = Parameter {
            name,
            ty,
            span: parameter_span,
            depth: parser
                .module
                .ty(ty)
                .map_or(1, |node| node.depth)
                .saturating_add(1),
        };
        let id = parser.add_parameter(parameter)?;
        parameters.push(id);
        if parser.take_punctuation(Punctuation::Comma)? {
            if matches!(
                parser.current().map(|token| &token.kind),
                Some(TokenKind::Punctuation(Punctuation::RightParen))
            ) {
                break;
            }
        } else {
            break;
        }
    }
    Ok(parameters)
}
