//! The typed tree between the named form and the bytes.

/// One value of the numeric wire. Texts are those of the request or of the
/// tables, so a tree copies none.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Wire<'j> {
    Nil,
    Bool(bool),
    U64(u64),
    I64(i64),
    F32(f32),
    F64(f64),
    Str(&'j str),
    /// An integer as its decimal text.
    Decimal(u64),
    Bin(Vec<u8>),
    Array(Vec<Wire<'j>>),
    Map(Vec<(Key, Wire<'j>)>),
    /// A BIN that holds the encoded value: one inserted row.
    Record(Box<Wire<'j>>),
    /// The write-operand extension over an encoded `FilterValue`.
    Operand(Box<Wire<'j>>),
}

/// A map key: the numeric wire has no others in a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Key {
    /// A member, a variant or a slot.
    Id(u64),
    /// A field of a record, as its storage key.
    Field(u64),
}

impl<'j> Wire<'j> {
    /// `{id: payload}`: a variant with a payload.
    pub(crate) fn variant(id: u64, payload: Wire<'j>) -> Self {
        Wire::Map(vec![(Key::Id(id), payload)])
    }

    /// `{0: value}`: a struct with one member.
    pub(crate) fn single(value: Wire<'j>) -> Self {
        Wire::variant(0, value)
    }
}
