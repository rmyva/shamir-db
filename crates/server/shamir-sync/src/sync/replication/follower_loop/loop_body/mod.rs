mod decode;
mod run;

#[cfg(test)]
pub(super) use decode::decode_events_strict;
pub use run::run_follower_loop;
#[cfg(test)]
pub(super) use run::run_follower_loop_internal;
pub(crate) use run::STALL_VISIBILITY_THRESHOLD;
