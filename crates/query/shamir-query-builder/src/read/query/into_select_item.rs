use shamir_query_types::read::SelectItem;

/// A select item before its textual field path is lowered against the query's
/// dictionary scope.
///
/// [`super::Query::select`] records these unlowered so a `select(...)` that
/// precedes [`super::Query::with_scope`] resolves against the same scope as
/// one that follows it (task #2387).
#[derive(Debug, Clone)]
pub enum PendingSelectItem {
    /// A pre-built item, already resolved.
    Ready(Box<SelectItem>),
    /// A textual field spelling, lowered when the query is built.
    Text {
        /// Textual path segments.
        path: Vec<String>,
        /// Presentation-only default display label.
        label: String,
    },
    /// An item with a declared output label (`AS label`), client-side only.
    Named {
        /// The named item.
        item: Box<PendingSelectItem>,
        /// Label of the output column.
        label: String,
    },
}

impl PendingSelectItem {
    /// Strip declared names; the outermost one wins.
    pub(super) fn unwrap_named(self) -> (Self, Option<String>) {
        match self {
            Self::Named { item, label } => (item.unwrap_named().0, Some(label)),
            other => (other, None),
        }
    }
}

impl IntoSelectItem for PendingSelectItem {
    fn into_select_item(self) -> PendingSelectItem {
        self
    }
}

/// Anything convertible into a [`PendingSelectItem`].
pub trait IntoSelectItem {
    /// Convert into an unlowered select item; lowering happens against the
    /// query's dictionary scope at build time.
    fn into_select_item(self) -> PendingSelectItem;
}

impl IntoSelectItem for &str {
    fn into_select_item(self) -> PendingSelectItem {
        PendingSelectItem::Text {
            path: vec![self.to_owned()],
            label: self.to_owned(),
        }
    }
}

impl IntoSelectItem for String {
    fn into_select_item(self) -> PendingSelectItem {
        PendingSelectItem::Text {
            path: vec![self.clone()],
            label: self,
        }
    }
}

impl IntoSelectItem for SelectItem {
    fn into_select_item(self) -> PendingSelectItem {
        PendingSelectItem::Ready(Box::new(self))
    }
}
