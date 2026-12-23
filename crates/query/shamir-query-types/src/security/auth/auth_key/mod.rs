//! Authentication-key DTOs for the key-admin operations (ids 28-31).

pub mod algorithm;
pub mod view;

pub use algorithm::AuthKeyAlgorithm;
pub use view::AuthKeyView;

#[cfg(test)]
mod tests;
