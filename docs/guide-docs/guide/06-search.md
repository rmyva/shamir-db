בְּשֵׁם יהוה הָרַחֲמָן וְהַחַנּוּן

[Русский](./ru/06-search.md)

# Floor 6 — Search: full-text, vector / embeddings

**When to climb here:** search or AI features are needed.

Up to this floor, queries to ShamirDB are exact matches (`filter.eq`), ranges
(`filter.between`) and patterns (`filter.like`). But real products ask: "find
the documents with the words *rust* and *world*" or "find the records that are
similar to this vector". This floor is about two specialised kinds of search:
**FTS** (full-text search) and **vector similarity** (ANN through HNSW).

## 1. FTS index: creation

An FTS index is built on a text field and speeds up search by words (tokens). It
is created with `ddl.createIndex` with `index_type: 'fts'`:

<!-- ts-declare q: number[] -->
```ts
import { ddl, Batch } from '@shamir/client';

await Batch.create('mk-fts')
  .add('idx', ddl.createIndex('body_fts', 'posts', [['body']], {
    index_type:    'fts',
    fts_tokenizer: 'whitespace',
  }))
  .execute(client, 'my_app');
```

Key options:

| Field | Description | Values |
|---|---|---|
| `index_type` | index type | `'fts'` |
| `fts_tokenizer` | tokenization algorithm | `'whitespace'`, `'unicode'`, `'stemmed_en'`, `'ngram3'`, … |
| `fts_language` | language hint (reserved) | a string; for now it does not affect `whitespace` |

### Tokenizers

| Tokenizer | Value | How it works |
|---|---|---|
| **Whitespace** | `'whitespace'` | Splits on spaces → lowercase. Fast and simple. |
| **Unicode** | `'unicode'` | Unicode-aware word boundaries (letters/digits vs punctuation). |
| **Ngram** | `'ngram2'` … `'ngram9'` | A sliding window over characters. For CJK languages and substring search. |
| **Full (stemming)** | `'stemmed_en'`, `'stemmed_ru'`, … | The full pipeline: words cut at punctuation and spaces → lowercase → **stopwords** → **Snowball stemming**. 18 languages. |

An example of a stemmed index:

```ts
await Batch.create('mk-stemmed')
  .add('idx', ddl.createIndex('body_stemmed', 'articles', [['content']], {
    index_type:    'fts',
    fts_tokenizer: 'stemmed_en',
  }))
  .execute(client, 'my_app');
```

With stemmed tokenization:
* the word `"running"` → stem `"run"` → the token is hashed → a posting entry.
* stopwords (`"the"`, `"a"`, `"is"`, …) are removed.
* the query `"was running"` → tokens `["run"]` (was is a stopword).

A `stemmed_*` index created by a build that cut words only at spaces must be
dropped and created again. One query may hold at most 1024 different words.

### Supported stemming languages

English, Russian, Arabic, Danish, Dutch, Finnish, French, German,
Greek, Hungarian, Italian, Norwegian, Portuguese, Romanian, Spanish,
Swedish, Tamil, Turkish. Stopword lists are curated for EN and RU.

## 2. FTS query

### AND mode (all tokens must be present)

```ts
import { filter } from '@shamir/client';

const rows = await db.query('posts')
  .where(filter.fts('body', 'hello world', 'and'))
  .rows();
```

The string `"hello world"` is tokenized by the same tokenizer as the index, and
the engine looks for records that contain **both** tokens.

The reply with BM25 ranking (the FTS index uses `index2_ranked`; the reply
structure is MessagePack on the wire):

```
{
  "results": {
    "r": {
      "records": [
        { "body": "hello rust world" }
      ],
      "stats": { "index_used": "index2_ranked" }
    }
  }
}
```

Records come from the most relevant one (Okapi BM25, k1=1.2, b=0.75). The score
itself is not part of the reply.

Next to other conditions `fts` is also answered by the index if they are joined
with `and`: the index searches for the words, the other conditions are checked
on the records found, and the order stays by relevance. If there are several
`fts` conditions, the first one sets the order.

> **Outside the index, records are not ranked.** Under `or` and `not`, inside a
> transaction and next to `vectorSimilarity` the table is read row by row: words
> are compared as the `fts` index of the field compares them, but the records
> are not ranked. `fts` compares literally (without word endings: `captains`
> does not find `captain`) on a field without an `fts` index, in a `$cond`
> condition and in the filter of a live subscription.

### OR mode (at least one token)

```ts
const rows = await db.query('posts')
  .where(filter.fts('body', 'apple banana', 'or'))
  .rows();
```

It returns the records with `"apple"` OR `"banana"`.

### Brute-force fallback

If an FTS index is **not** created, `filter.fts` still works: the engine scans
the table and checks every record. This is slow (O(n)), but works for
prototyping. When an index appears, the query switches to the index path
automatically.

## 3. BM25 ranking

The FTS index uses the **Okapi BM25** algorithm for ranking:

* **TF** (term frequency): how many times the token occurs in the document.
* **IDF** (inverse document frequency): how rare the token is in the corpus.
* **Doc length normalisation**: shorter documents get a bonus.
* **IDF is never below zero.** If a stale document counter disagrees with the
  postings, a term's inverse document frequency is clamped at zero instead of
  lowering a document's score.

> **Tokens are compared as written.** There is no Unicode normalisation: the
> same word in composed ("é") and decomposed ("e" + U+0301) form are different
> tokens. The `unicode` tokenizer now keeps an attached combining acute accent
> inside a word instead of splitting the word there; n-gram indexes still split
> a word at the mark, and the whitespace and `stemmed_*` tokenizers are
> unchanged. `unicode` indexes created before this behaviour must be dropped
> and created again — nothing marks an old index as such. Titlecase letters
> (category Lt, e.g. `ǅ` U+01C5, which lower-cases to `ǆ` U+01C6) now fold
> like any other letter in every word tokenizer; a `whitespace`, `unicode` or
> `stemmed_*` index filled by an earlier build can keep titlecase spellings as
> separate tokens — drop and create it again to fold the
> old entries. The Turkish dotted
> capital `İ` does not lower-case to what `istanbul`
> matches, and the Greek final sigma is a different token than the mid-word
> sigma in n-gram indexes. See `KNOWN_LIMITATIONS.md`, section 3 (Indexes).
The statistics (`doc_count`, `sum_doc_len`) are updated atomically on every
write. They are counted again from the rows each time the table is opened, so a
restart does not change the scores. The results are sorted by descending score.

## 4. Vector index: creation

For a "nearest neighbours" search over embeddings there is the HNSW index:

```ts
import { ddl, Batch } from '@shamir/client';

await Batch.create('mk-vec')
  .add('idx', ddl.createIndex('vec_idx', 'docs', [['embedding']], {
    index_type:    'vector',
    vector_dim:    128,
    vector_metric: 'cosine',
  }))
  .execute(client, 'my_app');
```

| Field | Description | Values |
|---|---|---|
| `index_type` | index type | `'vector'` |
| `vector_dim` | vector dimension | a number (default: 384) |
| `vector_metric` | distance metric | `'cosine'` (default), `'l2'`, `'dot'` |
| `vector_quantization` | scalar quantization (V5.2) | `'sq8'` (opt-in; see §8) |

> **One table has one vector index.** At present DDL refuses to create a second
> vector index on a table that already has one, regardless of the field or the
> dimension. The reason is in the infrastructure: `staged_vectors` in
> `TxContext` is keyed by the **table token** (not the index), and the
> post-commit `promote_vectors` delivers the same batch of vectors to **all**
> vector backends of the table, so two indexes with a different `dim` would lead
> to `DimMismatch` and a failed promotion. Until this pipeline is reworked for
> per-index keying, the restriction is held at the DDL level (a clear
> validation error instead of a silent failure at commit). Full support of
> multiple vector indexes is in `docs/dev-artifacts/BACKLOG.md`.


### Metrics

| Metric | Formula | When |
|---|---|---|
| `cosine` | cosine similarity | embeddings (NLP, vision), the most frequent |
| `l2` | Euclidean distance | spatial coordinates, physical quantities |
| `dot` | dot product | pre-normalised vectors |

> `dot` is treated as inner-product similarity (higher = closer). All three
> metrics are mapped internally by the HNSW adapter.

The computations use **SIMD**: AVX-512F (16-lane FMA), AVX2+FMA
(8-lane), NEON (aarch64), scalar fallback.

### Two-level search (exact vs approximate)

The adapter chooses the path automatically by the number of vectors:

* **≤ 256 vectors** (`BRUTE_FORCE_MAX`): exact brute-force KNN (precise,
  O(n)). 100% recall is guaranteed.
* **> 256 vectors**: HNSW (approximate nearest neighbor):
  * `ef_construction: 200`, `M: 16` are the graph parameters at build time.
  * `ef_search: 50` is the exploration width of the graph at search time
    (build-time default; overridden per query, see §6).
  * Top-k is limited to 10,000 (`MAX_TOPK`, protection against DoS).
  * Soft deletion (tombstones): `delete` does not rebuild the graph (see §11).

## 5. Vector query: the top-k nearest

```ts
import { filter } from '@shamir/client';

const rows = await db.query('docs')
  .where(filter.vectorSimilarity('embedding', [0.95, 0.1, 0.0], 5))
  .rows();
```

* The second argument is the query vector (an array of floats), of the same
  dimension as `vector_dim`.
* The third argument `k` is how many nearest neighbours to return.

The reply is ordered from the nearest vector to the farthest; the similarity
score itself is not part of it. The path is marked in `stats.index_used`:

```ts
// bare vectorSimilarity → ranked index path
// in the batch reply: results.<alias>.stats.index_used === 'index2_ranked'
```

### Where `vector_similarity` is rejected

The predicate is not checked on a single record: only the vector index answers
it. For this reason it is allowed only in a read, and only as the whole `where`
or as one element of its top-level `and`. The result is a validation error, not
rows picked at random:

* there is no ready vector index on the field (there is none, or it is still
  being built);
* inside `or` or `not`, or two such predicates in one `and`;
* an `asOf` / `history` read;
* `delete` and `update` (before the first record is read, and also before the
  actions of foreign keys), `when`, a subscription filter, `having`.

A ready index with no suitable vectors gives an empty reply.

## 6. Per-query `ef_search` and `oversample` (V1.1 / V3.1)

These options control the recall/latency trade-off **without rebuilding the
index**: a control point for each query.

### `ef_search` — HNSW exploration width

The higher `ef_search`, the more candidates HNSW examines on each layer of the
graph → higher recall, but higher latency. It is passed in the fourth argument
`opts`:

```ts
// narrow ef — fast, distant neighbours may be missed
const fast = await db.query('docs')
  .where(filter.vectorSimilarity('embedding', q, 3, { efSearch: 16 }))
  .rows();

// wide ef — higher recall, more expensive
const thorough = await db.query('docs')
  .where(filter.vectorSimilarity('embedding', q, 3, { efSearch: 256 }))
  .rows();
```

Defaults and limits:

* `None` (not set) → the adapter's build-time default (`ef_search: 50`).
* **Server-side clamp:** a value above `MAX_EF_SEARCH` (10,000) is not rejected;
  it is silently capped. `ef_search = 999_999_999` behaves the same as
  `ef_search = 10_000`.
* The implicit minimum is `max(ef_search, k)`: asking for `ef_search < k` makes
  no sense (k neighbours cannot be returned after examining fewer than k
  candidates).

When to tune: raise `ef_search` if recall@10 on your dataset is below the
target; lower it if latency matters more than accuracy. SQ8 indexes (§8)
usually want a somewhat larger `ef_search` because of the lossy distance on the
u8 graph.

### The chain builder `vs()`

For a fluent style there is `vs()` with the methods `.efSearch()` /
`.oversample()` (immutable, each method returns a new builder):

```ts
import { filter, vs } from '@shamir/client';

const f = vs('embedding', q, 10).efSearch(400).oversample(2).build();
const rows = await db.query('docs').where(f).rows();
```

### `oversample` — widening of candidates for filtered ANN

`oversample` is the candidate-widening multiplier for **filtered ANN** (§7): the
engine asks for `k′ = k × oversample` candidates, applies the residual predicate
and, if fewer than `k` survive, retries with a doubled `k′` (up to `MAX_TOPK`).

* Default (`None` for filtered ANN) → `2.0` (`DEFAULT_OVERSAMPLE`).
* Lower clamp: `< 1.0` is raised to `1.0` (`MIN_OVERSAMPLE`).
* On a **bare** `vectorSimilarity` (without `and`) `oversample` is accepted on
  the wire but not consumed: it widens only the filtered path.

```ts
// bare — oversample is accepted, no effect (there is no residual predicate)
await db.query('docs')
  .where(filter.vectorSimilarity('embedding', q, 2, { oversample: 3.0 }))
  .rows();
```

### Rust equivalents

In the Rust client (`shamir-query-builder`) the same options are available
through separate leaf constructors:

```rust
use shamir_query_builder::filter;

// ef_search only
let f = filter::vector_similarity_ef("embedding", q.to_vec(), 10, 400);

// ef_search + oversample together
let f = filter::vector_similarity_opts(
    "embedding", q.to_vec(), 10, Some(400), Some(2.0),
);
```

## 7. Filtered ANN: `and(vectorSimilarity, predicate)` (V3.1 / V3.2)

Filtered ANN is a hybrid of vector search and an ordinary predicate: "give the k
nearest vectors AMONG the records that satisfy the filter". The form of the
query is exactly `and` with **one** `vector_similarity` and one or several
residual predicates:

```ts
const rows = await db.query('docs')
  .where(filter.and(
    filter.vectorSimilarity('embedding', q, 3),
    filter.eq('group', 'g1'),
  ))
  .rows();

// in the batch reply: results.<alias>.stats.index_used === 'filtered_vector_scan'
```

Guarantees:
* Every returned record has passed the residual predicate.
* If the predicate matches nothing, the query terminates with 0 records
  (no endless retry, no hang).
* `stats.index_used == 'filtered_vector_scan'` (unlike `'index2_ranked'` for a
  bare vector query).

### Path selection by static thresholds (V3.2)

The engine itself chooses one of three internal paths depending on the
selectivity of the residual predicate (see
`docs/dev-artifacts/design/vector-compaction.md`,
`docs/dev-artifacts/benchmarks/vector/2026-07-05-filtered-ann.md`):

| Path | When it is chosen | How it works |
|---|---|---|
| **pre-filter** | the residual resolves to a secondary index and there are few candidates (≤ `PRE_FILTER_MAX_CANDIDATES` = 4096) | SIMD brute force over the allowed RID set (exact) |
| **post-filter** | there is no index for the residual OR there are many candidates | HNSW with `k′ = k × oversample`, then the residual filter + retry |
| **co-filter** | the residual is moderately selective (≤ `CO_FILTER_MAX_SELECTIVITY` = 0.20) | HNSW traversal with an allow-set (graph traversal that rejects nodes that are not allowed) |

Empirical crossovers (n=10K, dim=128, from the benchmark): pre-filter wins up to
~5–10% selectivity, post-filter at 10–25%, co-filter is competitive only at
≥25–50%. The thresholds are static and were chosen on one dataset (n=10K,
dim=128); on it co-filter was the slowest path in its own zone (≤20%), and the
thresholds need recalibration at a large n. **The client does not have to choose
the path**: the planner does it automatically.

### Oversample for filtered ANN

The per-query `oversample` (§6) controls the width of the candidate set on the
post-filter path:

```ts
// a more aggressive oversample → higher recall under strong selectivity
const f = filter.and(
  filter.vectorSimilarity('embedding', q, 3, { efSearch: 128 }),
  filter.eq('group', 'g1'),
);
```

## 8. SQ8 quantization (V5.2)

`vector_quantization: 'sq8'` turns on scalar quantization: every `f32`
component is compressed to `u8` (256 levels), and the adapter keeps u8 codes
instead of full vectors + two dual-graph modes.

```ts
await Batch.create('mk-sq8')
  .add('idx', ddl.createIndex('vec_sq8', 'docs', [['embedding']], {
    index_type:          'vector',
    vector_dim:          128,
    vector_metric:       'cosine',
    vector_quantization: 'sq8',
  }))
  .execute(client, 'my_app');
```

### Deferred fit (a two-phase transition)

The adapter does not quantize at once: it waits for data to accumulate.

* **Below `FIT_THRESHOLD` (256 vectors):** it works in f32 mode (exact brute
  force, recall guaranteed).
* **At the threshold of 256:** the quantizer is trained on the current dataset
  (per-dim `mins`/`scales`), a u8 HNSW graph is built, and the adapter switches
  to the quantized path. After the switch the f32 graph is **freed**, and memory
  is really saved.

> **The fit happens once.** The quantizer is trained exactly ONCE, on the first
> 256 vectors accumulated by the time the threshold is crossed, and it is **not
> retrained** afterwards when the distribution drifts. If the real data moves
> away over time from the distribution the quantizer was fitted on (other
> magnitudes, shifted means), the accuracy of the u8 codes drops: `mins`/`scales`
> no longer cover the current range, and the lossy distance degrades. In
> practice this is fine for static embedding models (the distribution is fixed
> by the model); for drifting domains the only lever today is to drop and
> recreate the index (training from scratch). An "on the fly" refit is in
> `docs/dev-artifacts/BACKLOG.md`.


### Dequant-rescore

The quantized distance is lossy, so on every search the u8 graph returns
overscan candidates (`16k+64`), and each candidate is **dequantized** and
re-ranked by the exact f32 distance (`O(dim · overscan)`). This keeps recall,
but makes sq8 ~3× slower than f32 at a small n (n=1200); the crossover is
expected on large datasets.

### Numbers (n=1200, dim=128, cosine)

From `docs/dev-artifacts/benchmarks/vector/2026-07-05-quantization.md` (QUICK
mode, f32 graph freed post-fit):

| Metric | f32 | sq8 |
|---|---|---|
| recall@10 | 1.000 (baseline) | **0.978** (≈ 2% drop) |
| RSS footprint | ~9.4 MiB | **~2.9 MiB** (median ratio ~0.29) |
| QPS (n=1200) | ~1400 | ~480 (~3× slower) |

Memory saving: sq8 takes ≈ 25–44% of the f32 footprint (median ~29%, the
theoretical limit is 4× = 25%; the spread is allocator fragmentation on
Windows). Recall@10 ≈ 0.978 is within the ≤5% target.

> When to turn sq8 on: the index is **in RAM** and saving memory matters more
> than peak QPS. On small datasets (< FIT_THRESHOLD) quantization is not
> activated at all: the adapter stays f32.

## 9. Persistence and crash recovery (V2.1–V2.4)

The vector index is durable: the graph survives a process restart and a crash.
The persistence stack has three layers.

### Snapshot (snapshot codec v3)

The HNSW graph is dumped to info_store as three kinds of records under
generation `N`:

* **Chunks**: the `hnsw_rs` dump files (`.graph` / `.data`), cut into pieces of
  ~1 MiB with a crc32 per chunk.
* **Sidecar**: a record in postcard format: the adapter maps (`rid_map`,
  `tombstones`, `vectors`), the build parameters, a cross-section crc32 and
  **`QuantMeta`**, the frozen parameters of the SQ8 quantizer
  (`mins`/`scales`/`dim`/`method`), so that after a restart quantization is
  restored without retraining.
* **Manifest**: the single source of truth about which generation is live.

`SNAPSHOT_FORMAT_VERSION` is now `3`; only version `3` is read. A snapshot in an
older format is refused, and the index is built again from the table rows.

### Delta log + generation flip

Between snapshots, tx mutations are written to the delta log (row by row).
`delta_applied_upto` in the manifest records how many delta chunks the current
generation has already absorbed. The threshold is the larger of 10,000 changes
and 5% of the live vectors: a snapshot rewrites all vectors, so with a fixed
threshold the disk writes per insert would grow together with the index. The
price is a longer open after a failure (up to 5% of the index is replayed).
`SHAMIR_VECTOR_SNAPSHOT_DELTA_THRESHOLD` sets the threshold as is. When the
delta accumulates, the engine:

1. Dumps a fresh snapshot (gen `N+1`). The dump itself publishes the manifest
   and its integrity record with `delta_applied_upto = 0`: gen `N+1` is live
   from here, and a restart at this point loads it and replays every delta
   chunk, which is idempotent.
2. Publishes the real absorption boundary (`new_delta_applied_upto`) through
   `flip_generation`.
3. Only then prunes the old generation's chunks and the absorbed delta chunks
   (index `< new_delta_applied_upto`) in bounded batches. A cleanup failure does
   not roll back publication. During recovery, when the earlier metadata could
   not be verified, the boundary is published without pruning.

### Cold-start behaviour

When a table is opened (`VectorBackend::restore_on_open`) the engine chooses the
path:

* **The snapshot is valid** → `load_snapshot` restores the graph from the dump
  in O(dump-size). The data rows are NOT scanned.
  (n=100K, dim=128: load ~3.4 s vs full rebuild ~16.4 s, **4.8× faster**.)
* **The snapshot is missing or damaged** → `rebuild`: a full O(rows × dim) scan
  of the last committed version of the table's rows + re-insert of every vector
  into a fresh graph. Rows that reach the table only while the journal is
  replayed after a crash are added right after the replay.

Crash safety (V2.4): any damage of the snapshot (truncated chunk → crc mismatch,
garbage manifest, `hnsw_rs` version mismatch) is routed to warn+rebuild without
aborting the open. This is checked by two DIFFERENT tests
(`crates/index/shamir-vector/src/tests/lifecycle/crash_recovery_tests.rs`):
fidelity: dumping and loading a snapshot of the same graph return IDENTICAL
neighbours and distances (a deterministic check with zero tolerance); and
quality: recall@10 of a freshly built graph (3K vectors, not 10K) against
brute-force ground truth, threshold ≥ 0.90. The threshold is confirmed by a
cross-platform run (`.github/workflows/hnsw-recall-matrix.yml`, started
manually): 60 runs (20 × Linux/macOS/Windows) gave a minimum of 0.968 and a
maximum of 0.998.

## 10. Transactions and FTS/Vector

FTS and Vector indexes are **projections** (overlay), like ordinary indexes.
Inside a transaction:

* Inserted records are immediately visible to vector search **inside the tx**
  (staged vectors).
* At commit the vectors are promoted into the HNSW graph.
* At rollback the staged vectors are discarded.

The delta log (§9) is written **only** on the tx-commit path
(`apply_committed_vectors`). Non-tx mutations (direct CRUD, replication) are
applied straight to the live adapter and reach persistence only through the next
snapshot / a rebuild after a crash.

## 11. Tombstone compaction (V4.2)

Deleting a vector is soft: the internal id is marked in `deleted`
(`scc::HashMap`), and the HNSW graph keeps the dead node. Over time the share of
tombstones grows, which degrades recall and inflates the memory footprint.

### When it runs

The commit path invokes the compaction check on every mutation ack: the
snapshot trigger (`trigger_snapshot_check`) calls `trigger_compaction_check`
first, so both jobs share the commit-ack hook. A triggered compaction runs
after the ack path of a mutation if:

* the index is **not configured for SQ8**: a quantized graph is skipped
  unconditionally (a #2636 data-loss guard — the deferred SQ8 fit can race
  the live-set scan of the compaction and lose vectors). On an SQ8 index
  tombstones therefore accumulate until you drop and recreate the index;
  on high-churn workloads prefer plain HNSW (see
  `KNOWN_LIMITATIONS.md`);
* at least one vector was deleted (`deleted_count() > 0`);
* `deleted_ratio() >= VECTOR_COMPACTION_RATIO_THRESHOLD` (**0.30**), AND
* `live_count() >= VECTOR_COMPACTION_MIN_LIVE` (**1000**) or
  `deleted_count() >= 1000`: tiny indexes are not compacted (the overhead
  is not justified).

A full rebuild clears tombstones; this happens when the snapshot is
missing or damaged at open. An ordinary restart restores the valid snapshot
**with** its tombstones (the snapshot sidecar captures them and the replayed
delta log re-marks the deletions), so a restart is not a cleanup.

### What happens

1. A **fresh** `HnswAdapter` without tombstones is built (rebuild-aside).
2. While it is being built, every hot-path mutation is **double-written** to the
   new adapter (`compaction_target`, lock-free `ArcSwapOption`, ~0 ns overhead
   when no compaction is running).
3. The live set of the old adapter is backfilled into the new one with
   `INSERT-IF-ABSENT` semantics (double-written values are newer and are not
   overwritten).
4. An atomic swap through `ArcSwap<AdapterSlot>` (RCU): the new adapter becomes
   live without blocking readers.
5. A forced snapshot from the new adapter + reset of `delta_count`.

The jobs do not overlap: the compaction reserves `snapshot_in_flight` for its
whole run (CAS before the rebuild task is spawned), and the snapshot trigger
skips while `compaction_in_flight` is set or the single-flight CAS on
`snapshot_in_flight` fails.

## 12. A full example: FTS + vector together

```ts
import { ddl, write, filter, Batch } from '@shamir/client';

// Create the table + two indexes
await Batch.create('setup')
  .add('mk-table', ddl.createTable('articles', { repo: 'main' }))
  .add('fts-idx', ddl.createIndex('title_fts', 'articles', [['title']], {
    index_type:    'fts',
    fts_tokenizer: 'stemmed_en',
  }))
  .add('vec-idx', ddl.createIndex('embedding_idx', 'articles', [['embedding']], {
    index_type:    'vector',
    vector_dim:    3,
    vector_metric: 'cosine',
  }))
  .execute(client, 'my_app');

// Insert data
await Batch.create('insert')
  .add('a1', write.insert('articles', [
    { title: 'Rust programming language', embedding: [1.0, 0.0, 0.0] },
  ]))
  .add('a2', write.insert('articles', [
    { title: 'Python for data science', embedding: [0.0, 1.0, 0.0] },
  ]))
  .execute(client, 'my_app');

// Search by text
const textRows = await db.query('articles')
  .where(filter.fts('title', 'programming', 'and'))
  .rows();

// Search by vector
const vecRows = await db.query('articles')
  .where(filter.vectorSimilarity('embedding', [0.9, 0.1, 0.0], 2))
  .rows();
```

## 13. Functional index (a bonus)

The third kind of `index2` is functional: an index on the **result of a
function** over a field. Example: case-insensitive search by email:

```ts
await Batch.create('mk-func-idx')
  .add('idx', ddl.createIndex('email_lower', 'users', [['email']], {
    index_type:    'functional',
    functional_op: 'lower',
  }))
  .execute(client, 'my_app');
```

A query through a computed filter:

```ts
const rows = await db.query('users')
  .where(filter.computed('lower', 'email', 'eq', 'alice@foo.com'))
  .rows();
```

The engine applies `lower(email)` to each record (or uses the index, if there is
one) and compares the result with `"alice@foo.com"`.

## What is important to know now (in small doses)

* **FTS without an index works, but slowly.** Create an index as soon as there
  are more than a few hundred records.
* **HNSW is approximate.** Recall@10 on 1K vectors: the observed range is
  90–100% (60 runs, 3 platforms: 58 × 100%, 2 × 90%,
  `.github/workflows/hnsw-recall-matrix.yml` run 38074322496; the test is
  `recall_at_10_on_1k_vectors`, one query). For exact KNN on small data (≤256)
  brute force is used automatically.
* **SQ8 quantization** (`vector_quantization: 'sq8'`) takes 25–44% of the RAM of
  f32 (measured at n=1200) with ~2% loss of recall@10: turn it on if the index
  is in RAM and memory matters more than peak QPS (see §8).
* **Per-query `efSearch` / `oversample`** are the recall / latency control point
  without rebuilding the index (see §6). `efSearch` is clamped to
  `MAX_EF_SEARCH` (10,000).
* **Filtered ANN** (`and(vectorSimilarity, predicate)`): automatic selection of
  pre/post/co-filter by static thresholds (see §7).
* **The dimension is fixed.** `vector_dim` is set when the index is created and
  does not change. A row may bring a list of exactly `vector_dim` numbers, each
  finite as `f32`; a row without the field, or with null, is stored and not
  indexed. An insert, or an update of that field, with any other value is refused
  with a validation error naming the index. Such rows stored by an earlier
  version are left out of the index and counted in the log.
  With `sq8`, data whose value range overflows `f32` arithmetic stays on `f32`.
  The same check applies on the query side: a query list of another length, or
  with a NaN or infinity, is refused with a validation error. Distances are
  ordered by a total order (NaN never breaks the ranking), but equal distances
  carry no tie promise: the order among equally distant records is not
  specified.
* **The vector index** survives a crash through snapshot v3 + delta log +
  rebuild fallback (§9). **A `ranked` FTS index reads all rows on every table
  open** (it counts documents and their lengths; a restart costs
  O(rows × indexes)). A functional index is not rebuilt at open: its records are
  on disk. Plain HNSW can compact tombstones automatically (§11); SQ8 retains
  them until a rebuild. Restoring a valid snapshot on restart does not reclaim
  them. A non-quantized index stores every vector twice (in the graph and in a map):
  roughly 8 × `dim` bytes per live vector plus 4 × `dim` bytes per tombstone,
  excluding graph, map and allocator overhead (`KNOWN_LIMITATIONS.md`,
  section 3).
* **The score is not part of the reply.** Only the order is visible: the best
  records come first.

## Where to go next

| Stuck on… | Climb to |
|---|---|
| "I am rolling out to production, metrics and a service are needed" | [Floor 7 — Operations](./07-operations.md) |
| "decentralisation / P2P is needed" | [Floor 8 — Interconnect](./08-interconnect.md) |
