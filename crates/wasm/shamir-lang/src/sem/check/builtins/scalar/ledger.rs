/// Why a registered funclib name is not callable from the language.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScalarStatus {
    /// Planned; needs its own review and signature.
    Staged,
    /// Not reachable through this ABI.
    Excluded,
}

/// Names of one folder sharing a status and a reason.
#[derive(Debug)]
pub struct ScalarLedgerGroup {
    pub folder: &'static str,
    pub status: ScalarStatus,
    pub reason: &'static str,
    pub names: &'static [&'static str],
}

const fn staged(
    folder: &'static str,
    reason: &'static str,
    names: &'static [&'static str],
) -> ScalarLedgerGroup {
    ScalarLedgerGroup {
        folder,
        status: ScalarStatus::Staged,
        reason,
        names,
    }
}

const fn excluded(
    folder: &'static str,
    reason: &'static str,
    names: &'static [&'static str],
) -> ScalarLedgerGroup {
    ScalarLedgerGroup {
        folder,
        status: ScalarStatus::Excluded,
        reason,
        names,
    }
}

/// Every registered name that is not in `SCALAR_SIGNATURES`. The host's
/// ledger test fails on a registry name listed in neither table.
pub const SCALAR_LEDGER: &[ScalarLedgerGroup] = &[
    excluded(
        "strings",
        "regular expressions are not available",
        &[
            "is_reg_match",
            "reg_query",
            "reg_query_all",
            "reg_captures",
            "reg_replace",
            "reg_split",
            "reg_count",
            "reg_find_index",
        ],
    ),
    staged(
        "math",
        "its result depends on the platform math library",
        &["pow", "exp", "ln", "log"],
    ),
    staged(
        "datetime",
        "the civil calendar wave is not enabled yet",
        &[
            "to_epoch_s",
            "to_epoch_ms",
            "from_epoch_s",
            "from_epoch_ms",
            "parse_rfc3339",
            "format_rfc3339",
            "parse",
            "format",
            "year",
            "month",
            "day",
            "hour",
            "minute",
            "second",
            "weekday",
            "is_weekend",
            "add_secs",
            "add_days",
            "diff_secs",
            "start_of_day",
            "start_of_week",
            "start_of_month",
            "truncate",
        ],
    ),
    excluded("datetime", "it reads the current time", &["now", "age"]),
    staged(
        "null",
        "optional and nil typing needs review",
        &["coalesce", "if_null", "nullif", "is_null"],
    ),
    staged(
        "arrays",
        "typed list operations are not available yet",
        &[
            "length",
            "get",
            "slice",
            "contains",
            "index_of",
            "first",
            "last",
            "flatten",
            "distinct",
            "sort",
            "sort_desc",
            "join",
            "sum",
            "min",
            "max",
            "avg",
        ],
    ),
    staged(
        "cast",
        "conversion ranges and precision need review",
        &[
            "to_int",
            "to_float",
            "to_dec",
            "to_string",
            "to_bool",
            "parse_int",
            "parse_float",
            "try_cast",
        ],
    ),
    staged(
        "validate",
        "bounded work of each format needs review",
        &[
            "is_ipv6",
            "luhn",
            "in_range",
            "is_json",
            "is_empty",
            "len_between",
        ],
    ),
    excluded(
        "validate",
        "regular expressions are not available",
        &["matches"],
    ),
    staged(
        "encode",
        "output amplification needs review",
        &[
            "base64_enc",
            "base64_dec",
            "base64url_enc",
            "base64url_dec",
            "hex_enc",
            "hex_dec",
            "base32_enc",
            "base32_dec",
            "url_encode",
            "url_decode",
            "html_escape",
            "json_escape",
            "to_json",
            "parse_json",
        ],
    ),
    staged(
        "object",
        "structural record results are not defined",
        &[
            "keys", "values", "entries", "has_key", "get_path", "merge", "pick", "omit",
        ],
    ),
    staged(
        "text",
        "each operation needs its own cost model",
        &[
            "normalize_nfc",
            "normalize_nfkc",
            "slugify",
            "word_count",
            "truncate_ellipsis",
        ],
    ),
    excluded(
        "text",
        "similarity work is quadratic",
        &["levenshtein", "jaro_winkler"],
    ),
    excluded(
        "value_nav",
        "it needs a typed navigation model",
        &["get_path", "array_length", "keys", "type_of", "exists"],
    ),
    excluded(
        "gen",
        "value generation is not deterministic",
        &["uuid_v4", "random", "random_bytes"],
    ),
    excluded(
        "crypto",
        "cryptography needs a separate capability review",
        &[
            "sha256",
            "sha512",
            "sha3_256",
            "blake3",
            "hmac_sha256",
            "ct_eq",
            "argon2id",
            "canonical_hash",
        ],
    ),
];
