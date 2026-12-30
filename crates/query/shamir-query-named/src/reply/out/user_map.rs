//! Objects whose keys are chosen by the user.

use crate::lower::EXPRESSIONS;

/// An object that is being written. Its keys tell whether the request half would
/// take it for a tag or an expression; that is known only at its end.
#[derive(Debug)]
pub(in crate::reply) struct UserMap {
    /// Where it begins in the text.
    start: usize,
    keys: usize,
    /// A key begins with `$`.
    marked: bool,
    /// It reads as an expression: a key makes one of it, however many others
    /// there are.
    operand: bool,
}

impl UserMap {
    pub(super) fn new(start: usize) -> Self {
        Self {
            start,
            keys: 0,
            marked: false,
            operand: false,
        }
    }

    /// It stands where every object without a tag is an expression.
    pub(in crate::reply) fn always_tagged(&mut self) {
        self.operand = true;
    }

    pub(super) fn add(&mut self, key: &str) {
        self.keys += 1;
        self.marked |= key.starts_with('$');
        // `$ref` does not run on its own.
        self.operand |= key != "$ref" && EXPRESSIONS.contains(&key);
    }

    pub(super) fn start(&self) -> usize {
        self.start
    }

    pub(super) fn is_ambiguous(&self) -> bool {
        self.operand || (self.marked && self.keys == 1)
    }
}
