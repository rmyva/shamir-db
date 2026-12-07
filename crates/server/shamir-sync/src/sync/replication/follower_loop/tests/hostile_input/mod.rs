//! Hostile-input tests for the follower-loop Pull decode consumer and the
//! seed-format readers (`decode_streams`, `fence::publications`) — #2158.

mod decode_streams_tests;
mod fence_publications_tests;
mod prng;
mod pull_body_tests;
mod watchdog;
