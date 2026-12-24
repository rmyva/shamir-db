# #2524 Settings, metrics, service, log

Read `00-common.md` first. Report: `20261224-072615-group-8-operations-and-product.md`, items Э-3, Э-6…15, Н-1…5. Done elsewhere: Э-1, 2, 4, 5.

First the two P1:

- Н-1: a misspelt key inside a nested section of the settings is ignored in silence (key pins, limits, logs). Refuse unknown keys at every level and name the key and its section.
- Э-3: eleven metrics of transactions and cleaning are always zero, because the exporter gets `None`. Bind them to the live sources; test them through a scrape of a server that did the work.

Then the P2 of the report in its order, then P3 as far as they are small. Leave names alone (metrics, exit codes, service name): list the inconsistencies in your report as questions instead of renaming.

This branch already adds `shamir_audit_events_lost_total`, `export/activity/process.rs` and `support/boot/data_dir.rs`; build on them. The alert rules are changed in another branch: do not touch `deploy/alerts`.
