# #2518 One condition, one answer, with and without an index

Read `00-common.md` first. Reports: `20261224-071529-data-and-correct-answers-audit.md` (9b, 15, 16, 18, P3) and `20261224-072727-audit-group-5-architecture.md` (34.2).

1. `ORDER BY` over mixed types compares inconsistently (`projection/order.rs`, about line 859): `sort_by` may panic. Define a total order between kinds, the one `sort_codec` uses.
2. `fts` under `or`, `not`, in transactions and in `UPDATE`/`DELETE` compares words literally, so `DELETE` takes other rows than `SELECT` shows. Use the tokenizer of the index; where no index exists keep the literal comparison and say so.
3. A functional index stores a missing field as `null` and answers differently from a scan.
4. A vector inserted and deleted in one transaction stays in the graph.
5. `GROUP BY` and `DISTINCT`: order of object keys; bytes against a list of numbers.
6. The text `9_223_372_036_854_775_808` equals a number in a scan only.
7. `float32` against a big integer (`eval_bytes.rs`, about line 489).

Main regression test: random rows of mixed types, every kind of index, random single and transactional writes with a fixed seed; after each step every condition is answered by the index and by a scan and both must agree. On failure print the seed, the step and the condition.
