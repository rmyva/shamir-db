/// Argument and result kinds of the `scalar_call` ABI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScalarType {
    String,
    I64,
    Bool,
    /// `[string]`; only ever a result.
    StringList,
    F64,
    /// `i64` or `f64`: every `Number` argument of one call has the same type,
    /// and a `Number` result is that type.
    Number,
}

/// One enabled funclib builtin. The canonical registry name is its stable
/// identity: it is what the module carries to the host.
#[derive(Debug, PartialEq, Eq)]
pub struct ScalarSignature {
    /// Canonical `folder/name`, at most 64 bytes.
    pub name: &'static str,
    /// Exact argument kinds; the arity is their count.
    pub params: &'static [ScalarType],
    pub result: ScalarType,
    /// The last parameter may repeat, so the arity is a minimum.
    pub variadic: bool,
}

impl ScalarSignature {
    /// The kind of the argument at `position`.
    pub(crate) fn param(&self, position: usize) -> Option<ScalarType> {
        self.params
            .get(position)
            .or_else(|| self.params.last().filter(|_| self.variadic))
            .copied()
    }
}

/// Every enabled builtin, sorted by name. The host keeps its own allowlist;
/// its tests pin both tables to each other and to the registry.
pub const SCALAR_SIGNATURES: &[ScalarSignature] = &[
    ScalarSignature {
        name: "math/abs",
        params: &[ScalarType::I64],
        result: ScalarType::I64,
        variadic: false,
    },
    ScalarSignature {
        name: "math/between",
        params: &[ScalarType::Number, ScalarType::Number, ScalarType::Number],
        result: ScalarType::Bool,
        variadic: false,
    },
    ScalarSignature {
        name: "math/ceil",
        params: &[ScalarType::F64],
        result: ScalarType::I64,
        variadic: false,
    },
    ScalarSignature {
        name: "math/clamp",
        params: &[ScalarType::Number, ScalarType::Number, ScalarType::Number],
        result: ScalarType::Number,
        variadic: false,
    },
    ScalarSignature {
        name: "math/floor",
        params: &[ScalarType::F64],
        result: ScalarType::I64,
        variadic: false,
    },
    ScalarSignature {
        name: "math/max",
        params: &[ScalarType::Number],
        result: ScalarType::Number,
        variadic: true,
    },
    ScalarSignature {
        name: "math/min",
        params: &[ScalarType::Number],
        result: ScalarType::Number,
        variadic: true,
    },
    ScalarSignature {
        name: "math/mod",
        params: &[ScalarType::I64, ScalarType::I64],
        result: ScalarType::I64,
        variadic: false,
    },
    ScalarSignature {
        name: "math/neg",
        params: &[ScalarType::I64],
        result: ScalarType::I64,
        variadic: false,
    },
    ScalarSignature {
        name: "math/round",
        params: &[ScalarType::F64],
        result: ScalarType::I64,
        variadic: false,
    },
    ScalarSignature {
        name: "math/sign",
        params: &[ScalarType::I64],
        result: ScalarType::I64,
        variadic: false,
    },
    ScalarSignature {
        name: "math/sqrt",
        params: &[ScalarType::F64],
        result: ScalarType::F64,
        variadic: false,
    },
    ScalarSignature {
        name: "math/trunc",
        params: &[ScalarType::F64],
        result: ScalarType::I64,
        variadic: false,
    },
    ScalarSignature {
        name: "strings/byte_length",
        params: &[ScalarType::String],
        result: ScalarType::I64,
        variadic: false,
    },
    ScalarSignature {
        name: "strings/concat",
        params: &[ScalarType::String],
        result: ScalarType::String,
        variadic: true,
    },
    ScalarSignature {
        name: "strings/contains",
        params: &[ScalarType::String, ScalarType::String],
        result: ScalarType::Bool,
        variadic: false,
    },
    ScalarSignature {
        name: "strings/ends_with",
        params: &[ScalarType::String, ScalarType::String],
        result: ScalarType::Bool,
        variadic: false,
    },
    ScalarSignature {
        name: "strings/index_of",
        params: &[ScalarType::String, ScalarType::String],
        result: ScalarType::I64,
        variadic: false,
    },
    ScalarSignature {
        name: "strings/length",
        params: &[ScalarType::String],
        result: ScalarType::I64,
        variadic: false,
    },
    ScalarSignature {
        name: "strings/lower",
        params: &[ScalarType::String],
        result: ScalarType::String,
        variadic: false,
    },
    ScalarSignature {
        name: "strings/ltrim",
        params: &[ScalarType::String],
        result: ScalarType::String,
        variadic: false,
    },
    ScalarSignature {
        name: "strings/pad_left",
        params: &[ScalarType::String, ScalarType::I64, ScalarType::String],
        result: ScalarType::String,
        variadic: false,
    },
    ScalarSignature {
        name: "strings/pad_right",
        params: &[ScalarType::String, ScalarType::I64, ScalarType::String],
        result: ScalarType::String,
        variadic: false,
    },
    ScalarSignature {
        name: "strings/repeat",
        params: &[ScalarType::String, ScalarType::I64],
        result: ScalarType::String,
        variadic: false,
    },
    ScalarSignature {
        name: "strings/replace",
        params: &[ScalarType::String, ScalarType::String, ScalarType::String],
        result: ScalarType::String,
        variadic: false,
    },
    ScalarSignature {
        name: "strings/reverse",
        params: &[ScalarType::String],
        result: ScalarType::String,
        variadic: false,
    },
    ScalarSignature {
        name: "strings/rtrim",
        params: &[ScalarType::String],
        result: ScalarType::String,
        variadic: false,
    },
    ScalarSignature {
        name: "strings/split",
        params: &[ScalarType::String, ScalarType::String],
        result: ScalarType::StringList,
        variadic: false,
    },
    ScalarSignature {
        name: "strings/starts_with",
        params: &[ScalarType::String, ScalarType::String],
        result: ScalarType::Bool,
        variadic: false,
    },
    ScalarSignature {
        name: "strings/substring",
        params: &[ScalarType::String, ScalarType::I64, ScalarType::I64],
        result: ScalarType::String,
        variadic: false,
    },
    ScalarSignature {
        name: "strings/trim",
        params: &[ScalarType::String],
        result: ScalarType::String,
        variadic: false,
    },
    ScalarSignature {
        name: "strings/upper",
        params: &[ScalarType::String],
        result: ScalarType::String,
        variadic: false,
    },
    ScalarSignature {
        name: "validate/is_email",
        params: &[ScalarType::String],
        result: ScalarType::Bool,
        variadic: false,
    },
    ScalarSignature {
        name: "validate/is_ipv4",
        params: &[ScalarType::String],
        result: ScalarType::Bool,
        variadic: false,
    },
    ScalarSignature {
        name: "validate/is_phone",
        params: &[ScalarType::String],
        result: ScalarType::Bool,
        variadic: false,
    },
    ScalarSignature {
        name: "validate/is_url",
        params: &[ScalarType::String],
        result: ScalarType::Bool,
        variadic: false,
    },
    ScalarSignature {
        name: "validate/is_uuid",
        params: &[ScalarType::String],
        result: ScalarType::Bool,
        variadic: false,
    },
];
