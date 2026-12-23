# repl codec-factory + pull (numeric wire)

Goal: fix repl_codec_factory_e2e::numeric_factory_follower_converges_to_leader
(divergence of follower rows/bookmark from leader) and
repl_pull_e2e::repl_hello_and_pull_with_events (journal never durable-lands).
Scope: crates/server/shamir-server/tests/repl/** + helpers; production only for proven bugs.
Numeric codec/DTOs in crates/query/shamir-query-types authoritative.
