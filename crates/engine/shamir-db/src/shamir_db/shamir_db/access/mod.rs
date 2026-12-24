mod authorize;
mod batch_gate;
mod gate;
mod groups;
mod meta;
pub(in crate::shamir_db::shamir_db) use batch_gate::AclMemo;
pub use gate::DictionaryPass;
