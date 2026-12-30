//! A parse error of a nested block names the block it came from.

use serde::de::{Deserialize, Deserializer, Error};

const MARK: &str = "section `";

macro_rules! section_deserializers {
    ($($name:ident => $section:literal,)+) => {$(
        pub(crate) fn $name<'de, D, T>(deserializer: D) -> Result<T, D::Error>
        where
            D: Deserializer<'de>,
            T: Deserialize<'de>,
        {
            T::deserialize(deserializer).map_err(|error| named($section, error))
        }
    )+};
}

/// The innermost block keeps its name; outer blocks do not add theirs.
fn named<E: Error>(section: &str, error: E) -> E {
    let text = error.to_string();
    if text.contains(MARK) {
        error
    } else {
        E::custom(format!("{MARK}{section}`: {text}"))
    }
}

section_deserializers! {
    logging => "logging",
    kdf_defaults => "kdf_defaults",
    read_cache => "read_cache",
    durability => "durability",
    transactions => "transactions",
    listeners => "listeners[]",
    kdf_override => "listeners[].kdf_override",
    tls => "tls",
    security => "security",
    connection => "security.connection",
    query_limits => "security.query_limits",
    tx => "security.tx",
    cursors => "security.cursors",
    rest_listener => "security.rest_listener",
    jack_listener => "security.jack_listener",
    audit => "audit",
    observability => "observability",
    replication => "replication",
    backup => "backup",
}
