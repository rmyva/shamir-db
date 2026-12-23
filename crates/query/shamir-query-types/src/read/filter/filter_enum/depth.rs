//! Depth walk over `Filter`/`FilterValue`/`SelectExpr` trees.

use super::filter_type::{Filter, MAX_FILTER_DEPTH};
use crate::read::filter::FilterValue;
use crate::read::SelectExpr;

/// One entry of the combined `Filter`/`FilterValue`/`SelectExpr` depth walk.
enum DepthNode<'a> {
    Filter(&'a Filter),
    Value(&'a FilterValue),
    SelectExpr(&'a crate::read::SelectExpr),
}

fn check_depth(depth: usize) -> Result<(), String> {
    if depth > MAX_FILTER_DEPTH {
        Err(format!(
            "filter nesting depth exceeds the nesting limit {MAX_FILTER_DEPTH}"
        ))
    } else {
        Ok(())
    }
}

pub fn check_filter_depth(filter: &Filter) -> Result<(), String> {
    check_filter_depth_at(filter, 1)
}

/// Validate nesting in an executable value surface (`FilterValue` or select expression).
pub fn check_filter_value_depth(value: &FilterValue) -> Result<(), String> {
    check_depth_tree(DepthNode::Value(value), 1)
}

pub fn check_select_expr_depth(expr: &crate::read::SelectExpr) -> Result<(), String> {
    check_depth_tree(DepthNode::SelectExpr(expr), 1)
}

fn check_depth_tree<'a>(root: DepthNode<'a>, start_depth: usize) -> Result<(), String> {
    let mut stack: Vec<(DepthNode<'a>, usize)> = vec![(root, start_depth)];
    while let Some((current, depth)) = stack.pop() {
        check_depth(depth)?;
        match current {
            DepthNode::Filter(f) => push_filter_children(f, depth, &mut stack),
            DepthNode::Value(v) => push_value_children(v, depth, &mut stack),
            DepthNode::SelectExpr(e) => push_select_expr_children(e, depth, &mut stack),
        }
    }
    Ok(())
}

/// Validate that a filter tree does not exceed `MAX_FILTER_DEPTH`, with the
/// root considered to already sit at `start_depth` levels of accumulated
/// nesting.
/// Callers checking a subtree in a larger structure should pass its accumulated
/// nesting depth as `start_depth`.
///
/// Walks both filter nesting and embedded FilterValue trees iteratively.
pub fn check_filter_depth_at(filter: &Filter, start_depth: usize) -> Result<(), String> {
    let mut stack: Vec<(DepthNode<'_>, usize)> = vec![(DepthNode::Filter(filter), start_depth)];
    while let Some((current, depth)) = stack.pop() {
        check_depth(depth)?;
        match current {
            DepthNode::Filter(f) => push_filter_children(f, depth, &mut stack),
            DepthNode::Value(v) => push_value_children(v, depth, &mut stack),
            DepthNode::SelectExpr(e) => push_select_expr_children(e, depth, &mut stack),
        }
    }
    Ok(())
}

/// Push `filter`'s immediate `Filter`/`FilterValue` children (at `depth +
/// 1`) onto the depth-walk stack. Mirrors `shamir-engine`'s
/// `compile_filter`/`resolve_filter_query` dispatch shape so every node
/// those functions can recurse into is also visited here.
fn push_filter_children<'a>(
    filter: &'a Filter,
    depth: usize,
    stack: &mut Vec<(DepthNode<'a>, usize)>,
) {
    match filter {
        Filter::And { filters } | Filter::Or { filters } => {
            for f in filters {
                stack.push((DepthNode::Filter(f), depth + 1));
            }
        }
        Filter::Not { filter } => {
            stack.push((DepthNode::Filter(filter), depth + 1));
        }
        Filter::Eq { value, .. }
        | Filter::Ne { value, .. }
        | Filter::Gt { value, .. }
        | Filter::Gte { value, .. }
        | Filter::Lt { value, .. }
        | Filter::Lte { value, .. }
        | Filter::FieldEq { value, .. }
        | Filter::Contains { value, .. } => {
            stack.push((DepthNode::Value(value), depth + 1));
        }
        Filter::In { values, .. }
        | Filter::NotIn { values, .. }
        | Filter::ContainsAny { values, .. }
        | Filter::ContainsAll { values, .. } => {
            for v in values {
                stack.push((DepthNode::Value(v), depth + 1));
            }
        }
        Filter::Between { from, to, .. } => {
            stack.push((DepthNode::Value(from), depth + 1));
            stack.push((DepthNode::Value(to), depth + 1));
        }
        Filter::ValueCompare { left, right, .. } => {
            stack.push((DepthNode::Value(left), depth + 1));
            stack.push((DepthNode::Value(right), depth + 1));
        }
        Filter::Computed {
            expr_args, value, ..
        } => {
            if let Some(args) = expr_args {
                for a in args {
                    stack.push((DepthNode::Value(a), depth + 1));
                }
            }
            stack.push((DepthNode::Value(value), depth + 1));
        }
        Filter::Like { .. }
        | Filter::ILike { .. }
        | Filter::Regex { .. }
        | Filter::IsNull { .. }
        | Filter::IsNotNull { .. }
        | Filter::Exists { .. }
        | Filter::NotExists { .. }
        | Filter::Fts { .. }
        | Filter::VectorSimilarity { .. } => {}
    }
}

/// Push `value`'s immediate `FilterValue`/`Filter` children (at `depth +
/// 1`) onto the depth-walk stack.
fn push_value_children<'a>(
    value: &'a FilterValue,
    depth: usize,
    stack: &mut Vec<(DepthNode<'a>, usize)>,
) {
    match value {
        FilterValue::Array(items) => {
            for item in items {
                stack.push((DepthNode::Value(item), depth + 1));
            }
        }
        FilterValue::FnCall { call } => {
            for arg in call.args() {
                stack.push((DepthNode::Value(arg), depth + 1));
            }
        }
        FilterValue::Expr { expr } => {
            for arg in &expr.args {
                stack.push((DepthNode::Value(arg), depth + 1));
            }
        }
        FilterValue::Cond { cond } => {
            stack.push((DepthNode::Filter(cond.condition.as_ref()), depth + 1));
            stack.push((DepthNode::Value(&cond.then), depth + 1));
            stack.push((DepthNode::Value(&cond.or_else), depth + 1));
        }
        FilterValue::Null
        | FilterValue::Bool(_)
        | FilterValue::Int(_)
        | FilterValue::Float(_)
        | FilterValue::String(_)
        | FilterValue::Binary(_)
        | FilterValue::FieldRef { .. }
        | FilterValue::QueryRef { .. }
        | FilterValue::Param { .. }
        | FilterValue::LiteralDocument { .. }
        | FilterValue::LiteralKey { .. }
        | FilterValue::Reactive { .. }
        | FilterValue::Navigation { .. } => {}
    }
}

fn push_select_expr_children<'a>(
    expr: &'a crate::read::SelectExpr,
    depth: usize,
    stack: &mut Vec<(DepthNode<'a>, usize)>,
) {
    match expr {
        SelectExpr::Add { left, right }
        | SelectExpr::Sub { left, right }
        | SelectExpr::Mul { left, right }
        | SelectExpr::Div { left, right } => {
            stack.push((DepthNode::SelectExpr(left), depth + 1));
            stack.push((DepthNode::SelectExpr(right), depth + 1));
        }
        SelectExpr::Field { .. } | SelectExpr::Literal { .. } => {}
    }
}
