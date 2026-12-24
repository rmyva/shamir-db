# #2534 Leftovers in the engine

Read `00-common.md` first. The items come from the reports of earlier agents, not from a check of the present code: confirm each one before you repair it, and report the ones that do not hold. The branch holds all repairs of #2515 to #2533.

Order (one after the other; stop and report rather than leave one half done):

1. Possible loss of rows: a corrupt row inside a cursor page makes the page shorter, and `fetch_offset_page` (`crates/server/shamir-server/src/engine/db_handler/cursor_handlers/fetch.rs`) concludes from the shorter page that nothing follows. The client then ends early without an error. The page and `has_more` must not depend on corrupt rows; the corrupt rows stay reported.
2. A repository that receives no write after a restart never cuts its changefeed journal, because the background task starts with the first commit. Start it when the repository opens, without making an idle repository busy (#2532 made it back off).
3. `AS OF` with `order by … limit` does not charge the rows it holds; `min`, `max`, `first` and `last` in `group by` do not charge the value a group keeps.
4. Sorting, grouping and scalar functions over many rows do not yield the runtime thread. Yield by work done, not by time. `PurgeHistory` during a long `SELECT` must not be starved by it, nor the other way round.
5. A number written as text with underscores (`"1_000"`) must not be read as a number by any of the parsers. A `Set` in `GROUP BY` and `DISTINCT` groups by its members, not by their order.
6. `Dec` through the engine API: an index key built from the tree and one built from the stored row must be equal. Order of unique entries when one transaction frees a value and takes it again.
7. A `ranked` full text index reads every row on each open to count documents and lengths. Only with a proof that the stored numbers belong to the state on disk; the count seal in `durability_access.rs` (`open_count_seal`, `seal_counts`) shows a way. Otherwise report.
8. Tests that are missing: work done by `update` and `delete` over a range at two sizes; the check after the lock of a pessimistic read under a concurrent writer; the direct reply path of indexed rows; `journal_floor` in Hello; a replica that pulls holds the journal.

Your files: `crates/engine`, `crates/index`, `crates/storage`, the cursor handlers of the server. Not yours: other server code, the clients, `.github`, `scripts`.
