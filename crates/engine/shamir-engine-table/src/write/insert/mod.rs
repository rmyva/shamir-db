//! `INSERT` execution on `TableManager`: the plain path (`execute`) and the
//! atomic get-or-create path of `on_conflict` (`on_conflict`).

pub(crate) mod execute;
mod on_conflict;
