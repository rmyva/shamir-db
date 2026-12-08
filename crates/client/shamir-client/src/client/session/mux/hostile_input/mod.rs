//! Hostile-input test modules shared by the mux decoders, the token status
//! mappers and the nested-receipt decoder. Wired here with standard module
//! paths only — no cross-folder `#[path]` declarations.

#[cfg(test)]
pub(super) mod reader_tests;
#[cfg(test)]
mod receipt_tests;
#[cfg(test)]
mod status_tests;
#[cfg(test)]
mod tests;
