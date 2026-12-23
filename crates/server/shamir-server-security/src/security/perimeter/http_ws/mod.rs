//! Listener helper retained after token removal: canonical authority parsing
//! used to configure the browser-profile session WSS listener (profile 0x02).

mod policy;

#[cfg(test)]
mod tests;

pub use policy::canonical_authority;
