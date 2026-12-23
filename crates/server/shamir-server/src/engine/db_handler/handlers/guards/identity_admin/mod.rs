//! Identity administration: the key-administration requests, logout, kick and
//! the session teardown they share. Re-exports only.

mod key_dispatch;
mod kick;
mod logout;
mod session_dispatch;
mod session_end;

pub(crate) use key_dispatch::dispatch_key_admin;
pub(crate) use session_dispatch::dispatch_session_end;
#[cfg(test)]
pub(in crate::engine::db_handler) use session_end::SessionCut;
