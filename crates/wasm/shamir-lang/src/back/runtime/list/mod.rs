//! Guest helpers of the list operations. A list cell keeps its element count
//! in the aux word and the address of its 16-byte element cells in the low
//! payload word. A region that `push` allocated also carries its capacity in
//! the high payload word; every other list has 0 there. An element already
//! seen through some list is never written again, so lists stay immutable.

mod build;
mod combine;
mod region;
mod sort;

pub(crate) use build::{
    emit_list_join, emit_list_push, emit_list_reverse, emit_list_set, emit_list_slice,
};
pub(crate) use combine::{emit_filter, emit_fold, emit_map};
pub(crate) use sort::{emit_sort, SortKey};
