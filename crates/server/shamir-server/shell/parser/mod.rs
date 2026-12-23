//! The shell parser package (design `docs/dev-artifacts/design/admin-shell.md`
//! §§4.1, §4.3, §5): module declarations and re-exports only. The grammar
//! lives in [`grammar`], the fixed help in [`help`], the bounded interactive
//! line reader in [`input`], session establishment and the secret-source
//! policy in [`session`], per-command dispatch in [`dispatch`], and the entry
//! points / run modes in [`run`].

mod dispatch;
mod grammar;
mod help;
mod input;
pub(crate) mod run;
mod session;

pub use run::run;
