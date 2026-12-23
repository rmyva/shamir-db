//! `+` and `value[i]` over strings, byte strings and lists.

use crate::api::Span;
use crate::sem::types::{TypeData, TypeId};

use super::super::super::pass::entry::{error_type, report, Checker};

/// True iff `+` joins values of this type.
pub(in crate::sem::check) fn concatenates(c: &Checker, ty: TypeId) -> bool {
    matches!(
        c.types.data(ty),
        Some(TypeData::String | TypeData::Bytes | TypeData::List(_))
    )
}

/// `left + right` for a concatenating `left`: both of one type, else `T003`.
pub(in crate::sem::check) fn check_concat(
    c: &mut Checker,
    left: TypeId,
    right: TypeId,
    right_span: Span,
) -> TypeId {
    if left == right {
        return left;
    }
    report(
        c,
        "T003",
        "operator + joins two strings, two byte strings or two lists of one element type"
            .to_string(),
        right_span,
    );
    error_type(c)
}

/// The type of `value[i]`: a list element, or a one-code-point string.
pub(in crate::sem::check) fn element_type(c: &Checker, ty: TypeId) -> Option<TypeId> {
    match c.types.data(ty) {
        Some(TypeData::List(element)) => Some(element),
        Some(TypeData::String) => Some(ty),
        _ => None,
    }
}
