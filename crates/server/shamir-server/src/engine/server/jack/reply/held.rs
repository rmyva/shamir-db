//! What a request leaves open in its session: a transaction or a cursor.

use std::sync::{Arc, Weak};

use shamir_connect::server::Sid;

use crate::cursor_registry::Cursor;
use crate::db_handler::ShamirDbHandler;
use crate::tx_registry::InteractiveTx;

/// A transaction or cursor that a request opened or moved. Only a caller who
/// reads the reply knows where it stands: without the reply it would write a row
/// twice or miss a page. So it ends with the reply, as on a stream connection.
pub(in crate::engine::server::jack) struct Held {
    handler: Arc<ShamirDbHandler>,
    state: State,
}

/// Weak and by identity: a newer one that got the same number is not touched.
enum State {
    Transaction(u64, Weak<InteractiveTx>),
    Cursor(u64, Weak<Cursor>),
}

/// The kind of [`Held`], for the texts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::engine::server::jack) enum HeldKind {
    Transaction,
    Cursor,
}

impl HeldKind {
    pub(in crate::engine::server::jack) const fn label(self) -> &'static str {
        match self {
            Self::Transaction => "transaction",
            Self::Cursor => "cursor",
        }
    }
}

impl Held {
    /// The open transaction `handle` of the session; `None` when it has none.
    pub(in crate::engine::server::jack) fn transaction(
        handler: &Arc<ShamirDbHandler>,
        handle: u64,
        sid: &Sid,
    ) -> Option<Self> {
        let tx = handler.tx_registry().get_owned(handle, sid).ok()?;
        Some(Self {
            handler: Arc::clone(handler),
            state: State::Transaction(handle, Arc::downgrade(&tx)),
        })
    }

    /// The open cursor `id` of the session; `None` when it has none.
    pub(in crate::engine::server::jack) fn cursor(
        handler: &Arc<ShamirDbHandler>,
        id: u64,
        sid: &Sid,
    ) -> Option<Self> {
        let cursor = handler.cursor_registry().get_owned(id, sid).ok()?;
        Some(Self {
            handler: Arc::clone(handler),
            state: State::Cursor(id, Arc::downgrade(&cursor)),
        })
    }

    /// Roll the transaction back or close the cursor. Returns what has ended by
    /// this; `None` when it was over already or is being committed.
    pub(in crate::engine::server::jack) fn end(self) -> Option<HeldKind> {
        match self.state {
            State::Transaction(handle, tx) => {
                let tx = tx.upgrade()?;
                self.handler.tx_registry().remove_owned(handle, &tx)?;
                Some(HeldKind::Transaction)
            }
            State::Cursor(id, cursor) => {
                let cursor = cursor.upgrade()?;
                // A page that is being made now is refused by this mark.
                if !cursor.begin_terminal_close() {
                    return None;
                }
                self.handler
                    .cursor_registry()
                    .remove_identity(id, &cursor)?;
                Some(HeldKind::Cursor)
            }
        }
    }
}
