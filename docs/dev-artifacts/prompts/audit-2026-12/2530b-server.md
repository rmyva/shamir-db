# #2535 Leftovers in the server, the shell and the guides

Read `00-common.md` first. The items come from the reports of earlier agents, not from a check of the present code: confirm each one before you repair it, and report the ones that do not hold. The branch holds all repairs of #2515 to #2533.

Order (one after the other; stop and report rather than leave one half done):

1. Rights, tests that are missing (repair what they find): a call without `x`; renaming a function into a folder; `db_execute` from a function against the rights and limits of its caller; items P3-2 of `20261224-073401-security-group-2-audit.md`.
2. A corrupt `schema_validator_id` is silently replaced at three places of `admin_schema.rs`. It is an error that names the table.
3. Slow `TxExecute` requests and cursor fetches are not in the slow-query log.
4. Operation: a counter of lost log lines; the start says when the last stop was not clean; no moment between the end of `BootProbe` and the main observability port in which `/healthz` does not answer; the generated service unit gets the protections of the packaged one.
5. An online backup that hangs does not keep the server from stopping within its shutdown budget. What was written stays recognisable as incomplete.
6. Alert rules for `shamir_audit_events_lost_total` and `shamir_connections_rejected_per_ip_total`, each with a `promtool` test that makes it fire.
7. The guides `node-client.md` and `rust-client.md`: their examples are type-checked in CI like the others; repair those that do not compile.
8. The wiring of `JournalPageCache` into `DbJournalSource`: a test that two subscriptions with different rights share a page and see different rows, and that a quarantined repository is refused although its page is cached.
9. `SECURITY_MODEL.md`: check against the code what a stolen `session_id` alone allows, and correct the text without a recipe. `fts` inside `$cond` and in live subscriptions compares literally: say so in the guide.
10. `crates/client/shamir-client/src/error.rs` has 999 lines: split it along its seams without a change of the public paths.

Your files: `crates/server` except the cursor handlers, `crates/client`, `deploy`, `docs/guide-docs`, the example check in `.github`. Not yours: `crates/engine`, `crates/index`, `crates/storage`, except new test files in `crates/engine/shamir-db/tests/access_security`.
