//! [`Insert`] builder for [`InsertOp`].
//!
//! FK1: exactly one ordered row sequence `records_idmsgpack:[BIN…]` — each
//! BIN holds one id-keyed storage MessagePack record with `K(F)` map keys.
//! Textual keys stay client-side until `build(scope)` lowers them through
//! the dictionary scope and encodes the row; an unknown spelling refuses
//! before any encoding. An EXT in a row makes it a template, not storage
//! bytes.

use shamir_query_types::read::FieldTarget;
use shamir_query_types::write::DVal;
use shamir_query_types::write::{ByteBuf, ConflictAction, InsertConflict, InsertOp, InsertSelect};
use shamir_query_types::TableRef;

use crate::dict::{self, require_detached, FieldResolver};
use crate::write::builder_error::BuilderError;
use crate::write::finite::dval_is_finite;
use crate::write::ops::doc::Doc;

/// Builder for [`InsertOp`].
pub struct Insert {
    table_ref: TableRef,
    rows: Vec<Doc>,
    row_dvals: Vec<DVal>,
    /// Pre-encoded id-keyed records (pass-through for fully-literal,
    /// client-interned rows). Coexists with `row()` rows in the same op,
    /// in declaration order.
    records_idmsgpack: Vec<ByteBuf>,
    select: Option<InsertSelect>,
    on_conflict: Option<InsertConflict>,
}

/// Create an [`Insert`] builder targeting the given table (default repo).
pub fn insert(table: impl Into<String>) -> Insert {
    Insert::into(table)
}

impl Insert {
    /// Create an insert targeting `table` in the default repo.
    pub fn into(table: impl Into<String>) -> Self {
        Self {
            table_ref: TableRef::new(table),
            rows: Vec::new(),
            row_dvals: Vec::new(),
            records_idmsgpack: Vec::new(),
            select: None,
            on_conflict: None,
        }
    }

    /// Create an insert targeting `table` in a specific `repo`.
    pub fn with_repo(repo: impl Into<String>, table: impl Into<String>) -> Self {
        let table = table.into();
        Self {
            table_ref: TableRef::with_repo(repo, table.clone()),
            ..Self::into(table)
        }
    }

    /// Append a single record ([`Doc`], lowered at `build(scope)`).
    pub fn row(mut self, value: Doc) -> Self {
        self.rows.push(value);
        self
    }

    /// Append multiple records.
    pub fn rows(mut self, values: impl IntoIterator<Item = Doc>) -> Self {
        self.rows.extend(values);
        self
    }

    /// Append one record as a pre-lowered [`DVal`] (keys already field IDs).
    pub fn row_dval(mut self, value: DVal) -> Self {
        self.row_dvals.push(value);
        self
    }

    /// Append one record already encoded as id-keyed storage msgpack.
    ///
    /// Pass-through write path for fully-literal, client-interned records:
    /// `bytes` is one record's id-keyed storage msgpack. Records with
    /// computed markers must use `row()` (an EXT makes the row a template).
    pub fn row_idmsgpack(mut self, bytes: impl Into<ByteBuf>) -> Self {
        self.records_idmsgpack.push(bytes.into());
        self
    }

    /// Restrict the returned inserted records to the given fields.
    ///
    /// Each field is a one-segment textual name resolved through `scope`
    /// (FK1: no dotted traversal in RETURNING projections).
    pub fn returning_fields(
        mut self,
        scope: &dyn FieldResolver,
        fields: impl IntoIterator<Item = impl Into<String>>,
    ) -> Result<Self, BuilderError> {
        let mut targets = Vec::new();
        for field in fields {
            let path =
                dict::single_segment(scope, field.into()).map_err(BuilderError::Dictionary)?;
            targets.push(FieldTarget::Source(path));
        }
        self.select = Some(InsertSelect {
            fields: Some(targets),
        });
        Ok(self)
    }

    /// Make this insert an atomic get-or-create. `target` columns are
    /// one-segment textual names resolved through `scope`; they must be
    /// non-empty, duplicate-free, and exactly the field set of a unique
    /// index of the target table.
    pub fn on_conflict_select(
        mut self,
        scope: &dyn FieldResolver,
        target: impl IntoIterator<Item = impl Into<String>>,
    ) -> Result<Self, BuilderError> {
        let mut targets = Vec::new();
        for field in target {
            let path =
                dict::single_segment(scope, field.into()).map_err(BuilderError::Dictionary)?;
            targets.push(path);
        }
        self.on_conflict = Some(InsertConflict {
            target: targets,
            action: ConflictAction::Select,
        });
        Ok(self)
    }

    /// Consume the builder and produce the wire DTO.
    ///
    /// Lowers every textual key through `scope` and encodes each row as one
    /// id-keyed storage MessagePack BIN (wire mode, `K(F)` keys, data order
    /// preserved). The whole input is checked before any op is produced.
    ///
    /// A scope that declares a repository is refused: the bare op would lose
    /// it. Use [`crate::batch::Batch::try_insert`].
    pub fn build(self, scope: &dyn FieldResolver) -> Result<InsertOp, BuilderError> {
        require_detached(scope)?;
        let mut records_idmsgpack = Vec::with_capacity(self.rows.len() + self.row_dvals.len());
        // Declaration order: textual rows first, then pre-encoded rows —
        // mirrored by `row_dval` pushing into `row_dvals` before the
        // pass-through records are appended below.
        for row in &self.rows {
            let dval = row.clone().build(scope)?;
            let bytes = shamir_query_types::wire::codec::wire_encode(&dval)
                .map_err(|e| BuilderError::RecordEncode(e.to_string()))?;
            records_idmsgpack.push(ByteBuf::from(bytes));
        }
        for dval in &self.row_dvals {
            if !dval_is_finite(dval) {
                return Err(BuilderError::NonFiniteFloat);
            }
            let bytes = shamir_query_types::wire::codec::wire_encode(dval)
                .map_err(|e| BuilderError::RecordEncode(e.to_string()))?;
            records_idmsgpack.push(ByteBuf::from(bytes));
        }
        records_idmsgpack.extend(self.records_idmsgpack);
        Ok(InsertOp {
            insert_into: self.table_ref,
            records_idmsgpack,
            select: self.select,
            on_conflict: self.on_conflict,
        })
    }
}
