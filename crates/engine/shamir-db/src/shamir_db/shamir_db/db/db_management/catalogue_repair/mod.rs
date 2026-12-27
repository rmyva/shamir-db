//! What a start does about a catalogue a crash left in part: unfinished
//! renames, and repositories left without their database.

mod lost;
mod open;
mod orphans;
mod renames;

pub(super) use renames::PendingRename;

#[cfg(test)]
mod tests;
