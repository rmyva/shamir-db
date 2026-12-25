# #2565 A new directory survives a power loss

Read `00-common.md` first.

**Problem.** On Linux a new directory is lost in a power cut until its parent directory is synced. The segment files are synced with their folder, but the folder itself is not:
- `<repo>.shamirwal`: `crates/engine/shamir-engine-tx/src/commit/core/durability_access.rs` near 145 and `crates/storage/shamir-wal/src/segment_set/segment_set.rs` near 217;
- the database directory under `data_root`: `crates/engine/shamir-db/src/shamir_db/execute/admin_db/admin_db_repo.rs` near 370 and 399, and what `fresh_repo_dir` makes.

So the first `synced` commit of a new repository can be acknowledged and lost with its folder.

**Wanted.**
1. One helper in the lowest crate all callers already depend on (`shamir-wal` has `fsync_parent_dir`): create the missing levels of a path and sync the parent of each level it created. An existing path costs no sync. An error of the sync is returned, not logged: the caller has not yet promised anything. On Windows it does what `fsync_parent_dir` does there. No new dependency.
2. All places above use it. Look for others on the way of a new database, repository or table to its first acknowledged commit, the start of the server (`data_dir` itself, `durable_stores.rs`) included; list each with your verdict. Fjall syncs its own folders: check that it also syncs the parent of the folder it creates, and sync it here if not.
3. Blocking calls stay off the runtime threads.
4. Tests: the helper reports which directories it synced through a test seam (as the existing seams do), so a test proves the parents are synced for a new repository and nothing is synced for an existing one. Say why each is red on the old code.

**Documents.** `CHANGELOG.md`. `KNOWN_LIMITATIONS.md` only if it says otherwise.

Your files: the crates named above and `shamir-server` start code if needed. Not yours: `storage_fjall/worker.rs`, `store.rs`, `repo.rs` of `shamir-storage` (another branch changes them), `db_handler`, `.github`.
