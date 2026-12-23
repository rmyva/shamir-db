//! Which repositories a request sends field ids of, and the refusals a network
//! request earns for it before anything runs. Re-exports only.

mod preflight;

pub use preflight::check_field_scopes;

#[cfg(test)]
mod tests;
