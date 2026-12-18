use shamir_query_types::read::SelectItem;

use crate::dict::{field_target, DictError, FieldResolver};

/// Anything convertible into a [`SelectItem`] plus an optional local
/// display label (presentation-only; FK1 carries numeric output slots).
pub trait IntoSelectItem {
    /// Convert into a select item resolved against `scope`, with its
    /// optional explicit display label.
    fn into_select_item(
        self,
        scope: &dyn FieldResolver,
    ) -> Result<(SelectItem, Option<String>), DictError>;
}

impl IntoSelectItem for &str {
    fn into_select_item(
        self,
        scope: &dyn FieldResolver,
    ) -> Result<(SelectItem, Option<String>), DictError> {
        field_target(scope, self).map(|path| {
            (
                SelectItem::Field {
                    path,
                    alias: shamir_query_types::read::OutputSlot(0),
                },
                Some(self.to_owned()),
            )
        })
    }
}

impl IntoSelectItem for String {
    fn into_select_item(
        self,
        scope: &dyn FieldResolver,
    ) -> Result<(SelectItem, Option<String>), DictError> {
        IntoSelectItem::into_select_item(self.as_str(), scope)
    }
}

impl IntoSelectItem for SelectItem {
    fn into_select_item(
        self,
        _scope: &dyn FieldResolver,
    ) -> Result<(SelectItem, Option<String>), DictError> {
        Ok((self, None))
    }
}
