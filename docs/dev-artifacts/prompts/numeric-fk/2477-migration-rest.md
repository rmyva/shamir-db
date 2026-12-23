# Brief 2477 (rest of migration-history): three findings of your last report

Task #2477. Same worktree, same rules as the earlier brief of this lane. Prove each with a test that fails today; if one is wrong, say so and leave the code alone.

1. **Create, then rename, in one migration body.** The final check looks for the old name, fails and leaves the database fenced. Let the final check follow later renames of the body (tables, indexes, functions, validators), for a resumed run too. The e2e scenario in `rust_migration_tests.rs` then needs another real trigger for `PostconditionFailed`; do not drop that assertion. Update `07-operations.md`.
2. **`setTableSchema` / `addSchemaRule` / `createTable` with a schema outside a migration (TypeScript): `one_of` with map values** probably sends string keys. Check the bytes the server reads (Rust DTO), then fix all paths and the REST client. Compare with the Rust and Node clients.
3. **`create_index` and `drop_index` outside a migration while a backup copies.** Establish by reading what the restored copy holds: descriptor without entries, entries without descriptor, or a half-built index taken as complete. Write the server test beside `catalogue_changes_during_backup_tests.rs`. If the copy can be wrong, refuse the operation during a backup like the other catalogue changes (authorize first, `tx_conflict`), and document it in `03-storage.md`.

Report in English, one standalone message, naming #2477.
