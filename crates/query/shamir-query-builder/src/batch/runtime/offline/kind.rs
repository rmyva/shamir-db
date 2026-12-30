//! What a batch may become.

use std::fmt::Debug;

mod sealed {
    pub trait Sealed {}
}
pub(super) use sealed::Sealed;

/// What a [`Batch`](crate::batch::Batch) may become: a numeric request
/// ([`Numeric`]) or the named form ([`Offline`](super::Offline)).
pub trait BatchKind: Sealed + Clone + Debug {
    /// Whether its field ids are those of [`OfflineNames`](super::OfflineNames).
    #[doc(hidden)]
    const OFFLINE: bool;

    /// Keep the declared labels of the read in `slot`.
    #[doc(hidden)]
    fn keep_labels(&mut self, slot: u64, labels: Vec<Option<String>>);

    /// Run a codec over values with the field ids of this kind.
    #[doc(hidden)]
    fn codec<T>(run: impl FnOnce() -> T) -> T;
}

/// A batch with the field ids of a server's dictionary: it becomes a
/// `BatchRequest`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Numeric;

impl Sealed for Numeric {}

impl BatchKind for Numeric {
    const OFFLINE: bool = false;

    /// A scope that names reply rows has them already.
    fn keep_labels(&mut self, _slot: u64, _labels: Vec<Option<String>>) {}

    fn codec<T>(run: impl FnOnce() -> T) -> T {
        run()
    }
}
