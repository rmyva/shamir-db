//! Type expressions of the dictionary.

/// How a member is written, from its Rust type as the dictionary spells it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Ty {
    Bool,
    /// An unsigned integer up to this bound.
    Unsigned(u64),
    /// A `u64` that is not zero, written as its decimal text.
    NonZeroText,
    Signed,
    F32,
    F64,
    Str,
    Bytes,
    /// Bytes of a fixed length, as BIN.
    FixedBytes(usize),
    /// Bytes of a fixed length, as an array of integers.
    ByteArray(usize),
    Option(Box<Ty>),
    List(Box<Ty>),
    /// A list of exactly this length.
    Fixed(usize, Box<Ty>),
    /// A type of the tables, or one with a rule of its own.
    Named(&'static str),
}

impl Ty {
    /// Whether `null` is one of its values. An option of such a type that is `null`
    /// holds this value; only the member that is not there holds none.
    pub(crate) fn has_null(&self) -> bool {
        matches!(self, Ty::Named("FilterValue"))
    }

    /// Read a type expression without spaces; `None` when it has another form.
    pub(super) fn parse(text: &'static str) -> Option<Ty> {
        if let Some(inner) = text.strip_prefix('[') {
            let (item, len) = inner.strip_suffix(']')?.split_once(';')?;
            let len = len.parse().ok()?;
            return Some(match (item, len) {
                // The dictionary incarnation is BIN, a checksum is an array.
                ("u8", 16) => Ty::FixedBytes(len),
                ("u8", _) => Ty::ByteArray(len),
                _ => Ty::Fixed(len, Box::new(Ty::parse(item)?)),
            });
        }
        let (path, argument) = match text.split_once('<') {
            Some((path, rest)) => (path, Some(rest.strip_suffix('>')?)),
            None => (text, None),
        };
        let name = path.rsplit("::").next()?;
        Some(match (name, argument) {
            ("Vec", Some("u8")) => Ty::Bytes,
            ("Vec", Some(item)) => Ty::List(Box::new(Ty::parse(item)?)),
            ("Option", Some(item)) => Ty::Option(Box::new(Ty::parse(item)?)),
            ("Box", Some(item)) => Ty::parse(item)?,
            ("bool", None) => Ty::Bool,
            ("u8", None) => Ty::Unsigned(u8::MAX.into()),
            ("u16", None) => Ty::Unsigned(u16::MAX.into()),
            ("u32", None) => Ty::Unsigned(u32::MAX.into()),
            ("u64" | "usize", None) => Ty::Unsigned(u64::MAX),
            ("i64", None) => Ty::Signed,
            ("f32", None) => Ty::F32,
            ("f64", None) => Ty::F64,
            ("String", None) => Ty::Str,
            // Maps and foreign generics have a rule of their own.
            (name, _) => Ty::Named(name),
        })
    }
}
