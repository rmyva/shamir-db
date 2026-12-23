/**
 * The standalone nested accept vectors added by the grammar round (task
 * #2114, 19 goldens over the three new slice types), split out of
 * `root/__tests__/root-nested-standalone.test.ts` (its folders are at their
 * entry limits). The table is spread into `NESTED_ACCEPT_VECTORS` there,
 * which owns the exhaustiveness checks against the shared JSON fixture; the
 * round controls live in `./grammar-controls.test.ts`.
 */

import { type NestedAcceptRow } from '../../../ids/__tests__/standalone-c4-vectors.js';

/**
 * The grammar-round standalone accept vectors. Every `expected` is the
 * named form `readSliceValue` produces and the ONLY form `writeSliceValue`
 * re-encodes canonically. DOUBLE-OPTION named form (round grammar): the key
 * ABSENT is the outer `None`, the key `null` is `Some(None)`, the key's
 * number is `Some(Some(v))` (buffer_config_tests.rs lines 184-201).
 */
export const GRAMMAR_NESTED_ACCEPT_VECTORS: ReadonlyArray<NestedAcceptRow> = [
  // buffer-config-patch-empty (1 byte): 80 = fixmap(0), every member's outer
  // `None` skipped (PATCH_EMPTY, buffer_config_tests.rs line 184). The
  // decoded named form fills the plain `Option` members `null`; the
  // double-option `ttl_ms` key stays ABSENT (the outer `None`).
  // Recount #1: 1. Recount #2: 2 hex digits, even.
  { name: 'buffer-config-patch-empty', type: 'BufferConfigPatch', expected: {
      max_bytes: null,
      max_entries: null,
      flush_interval_ms: null,
      flush_batch_size: null,
    } },
  // buffer-config-patch-ttl-null (3 bytes): 81 02 c0 = {2: nil} — the
  // explicit `Some(None)` (PATCH_TTL_NULL, buffer_config_tests.rs line 187).
  // Recount #1: 1 + 2 = 3. Recount #2: 6 hex digits, even.
  { name: 'buffer-config-patch-ttl-null', type: 'BufferConfigPatch', expected: {
      max_bytes: null,
      max_entries: null,
      ttl_ms: null,
      flush_interval_ms: null,
      flush_batch_size: null,
    } },
  // buffer-config-patch-ttl-127 (3 bytes): 81 02 7f = {2: 127} — the
  // `Some(Some(127))` (PATCH_TTL_127, buffer_config_tests.rs line 190).
  // Recount #1: 1 + 2 = 3. Recount #2: 6 hex digits, even. The absent plain
  // `Option` members decode `null` (only the double-option member leaves
  // its key ABSENT for the outer `None`).
  { name: 'buffer-config-patch-ttl-127', type: 'BufferConfigPatch', expected: {
      max_bytes: null,
      max_entries: null,
      ttl_ms: 127,
      flush_interval_ms: null,
      flush_batch_size: null,
    } },
  // buffer-config-patch-full (24 bytes): 85 = fixmap(5); 00 cc ff (Some(255)),
  // 01 cd 01 00 (Some(256)), 02 00 (Some(Some(0))), 03 cd ff ff (Some(65535)),
  // 04 cf + 8 bytes (Some(4294967296)) (PATCH_FULL, buffer_config_tests.rs
  // lines 193-201). Recount #1: 1 + 3 + 4 + 2 + 4 + 10 = 24. Recount #2:
  // 48 hex digits, even.
  { name: 'buffer-config-patch-full', type: 'BufferConfigPatch', expected: {
      max_bytes: 255,
      max_entries: 256,
      ttl_ms: 0,
      flush_interval_ms: 65535,
      flush_batch_size: 4294967296,
    } },
  // alter-buffer-config-op-minimal (12 bytes): 83 = fixmap(3); 00 a1 74 ("t",
  // 3), 01 a4 "main" (6), 02 80 (the empty patch: every member's outer `None`
  // skipped; the decoded named form fills the plain `Option` members null)
  // (ALTER_MINIMAL, buffer_ops_tests.rs lines 48-53). Recount #1:
  // 1 + 3 + 6 + 2 = 12. Recount #2: 24 hex digits, even.
  { name: 'alter-buffer-config-op-minimal', type: 'AlterBufferConfigOp', expected: {
      alter_buffer_config: 't',
      repo: 'main',
      patch: {
        max_bytes: null,
        max_entries: null,
        flush_interval_ms: null,
        flush_batch_size: null,
      },
    } },
  // alter-buffer-config-op-ttl-null (14 bytes): as minimal but 02 81 02 c0
  // (the patch carries {2: nil} — `Some(None)`) (ALTER_TTL_NULL,
  // buffer_ops_tests.rs lines 57-62). Recount #1: 1 + 3 + 6 + 4 = 14.
  // Recount #2: 28 hex digits, even.
  { name: 'alter-buffer-config-op-ttl-null', type: 'AlterBufferConfigOp', expected: {
      alter_buffer_config: 't',
      repo: 'main',
      patch: {
        max_bytes: null,
        max_entries: null,
        ttl_ms: null,
        flush_interval_ms: null,
        flush_batch_size: null,
      },
    } },
  // interner-delta-one-entry (9 bytes): 82 = fixmap(2); 00 03 (epoch 3),
  // 01 91 92 01 a1 61 (entries = one pair [1, "a"]: array(1) of array(2))
  // (ONE_ENTRY, interner_delta_tests.rs line 9). Recount #1:
  // 1 + 2 + 6 = 9. Recount #2: 18 hex digits, even.
  { name: 'interner-delta-one-entry', type: 'InternerDelta', expected: {
      epoch: 3,
      entries: [[1, 'a']],
    } },
  // interner-delta-empty (5 bytes): 82 00 03 01 90 — the empty entries array
  // (no skip attribute: written; interner_delta_tests.rs lines 30-36).
  // Recount #1: 1 + 2 + 2 = 5. Recount #2: 10 hex digits, even.
  { name: 'interner-delta-empty', type: 'InternerDelta', expected: {
      epoch: 3,
      entries: [],
    } },
  // interner-delta-two-entries (13 bytes): 82 = fixmap(2); 00 03 (epoch 3),
  // 01 92 (entries array(2)) + pair 92 01 a1 61 ([1, "a"]) + pair 92 02 a1 62
  // ([2, "b"]). Established from the exact Rust source (plain derives,
  // tuples as arrays via `indexed_keys.rs` serialize_tuple) plus the
  // converted oracle's pinned encoding: each pair token-for-token equals the
  // ONE_ENTRY pair (92 01 a1 61, interner_delta_tests.rs line 9), the epoch
  // pos-fixint width by the boundary grid (lines 43-47), the str fixstr by
  // the same ONE_ENTRY literal. Recount #1: 1 + 2 + 1 + 1 + 4 + 4 = 13.
  // Recount #2: 26 hex digits, even.
  { name: 'interner-delta-two-entries', type: 'InternerDelta', expected: {
      epoch: 3,
      entries: [[1, 'a'], [2, 'b']],
    } },
  // The nine epoch boundary frames the oracle pins and the earlier vectors
  // did not cover yet (interner_delta_tests.rs lines 43-61; frame = `82 00
  // <suffix> 01 90`, empty entries). Each suffix is the canonical u64
  // encoding from the oracle boundary grid, copied verbatim.
  // interner-delta-epoch-0 (5 bytes): 82 00 00 01 90. Recount #1: 4 + 1
  // (pos-fixint 00). Recount #2: 10 hex digits, even.
  { name: 'interner-delta-epoch-0', type: 'InternerDelta', expected: { epoch: 0, entries: [] } },
  // interner-delta-epoch-127 (5 bytes): 82 00 7f 01 90. Recount #1: 4 + 1
  // (pos-fixint 7f). Recount #2: 10 hex digits, even.
  { name: 'interner-delta-epoch-127', type: 'InternerDelta', expected: { epoch: 127, entries: [] } },
  // interner-delta-epoch-128 (6 bytes): 82 00 cc 80 01 90. Recount #1: 4 + 2
  // (uint8 cc 80). Recount #2: 12 hex digits, even.
  { name: 'interner-delta-epoch-128', type: 'InternerDelta', expected: { epoch: 128, entries: [] } },
  // interner-delta-epoch-255 (6 bytes): 82 00 cc ff 01 90. Recount #1: 4 + 2
  // (uint8 cc ff). Recount #2: 12 hex digits, even.
  { name: 'interner-delta-epoch-255', type: 'InternerDelta', expected: { epoch: 255, entries: [] } },
  // interner-delta-epoch-256 (7 bytes): 82 00 cd 01 00 01 90. Recount #1:
  // 4 + 3 (uint16 cd 01 00). Recount #2: 14 hex digits, even.
  { name: 'interner-delta-epoch-256', type: 'InternerDelta', expected: { epoch: 256, entries: [] } },
  // interner-delta-epoch-65535 (7 bytes): 82 00 cd ff ff 01 90. Recount #1:
  // 4 + 3 (uint16 cd ff ff). Recount #2: 14 hex digits, even.
  { name: 'interner-delta-epoch-65535', type: 'InternerDelta', expected: { epoch: 65535, entries: [] } },
  // interner-delta-epoch-65536 (9 bytes): 82 00 ce 00 01 00 00 01 90.
  // Recount #1: 4 + 5 (uint32 ce 00 01 00 00). Recount #2: 18 hex digits, even.
  { name: 'interner-delta-epoch-65536', type: 'InternerDelta', expected: { epoch: 65536, entries: [] } },
  // interner-delta-epoch-4294967295 (9 bytes): 82 00 ce ff ff ff ff 01 90.
  // Recount #1: 4 + 5 (uint32 ce ff ff ff ff). Recount #2: 18 hex digits, even.
  { name: 'interner-delta-epoch-4294967295', type: 'InternerDelta', expected: { epoch: 4294967295, entries: [] } },
  // interner-delta-epoch-4294967296 (13 bytes): 82 00 cf 00 00 00 01 00 00
  // 00 00 01 90. Recount #1: 4 + 9 (uint64 cf + 8 bytes). Recount #2:
  // 26 hex digits, even.
  { name: 'interner-delta-epoch-4294967296', type: 'InternerDelta', expected: { epoch: 4294967296, entries: [] } },
  // interner-delta-epoch-u64max (13 bytes): 82 00 cf ff ff ff ff ff ff ff ff
  // 01 90 = `8200cfffffffffffffffff0190` (epoch u64::MAX = cf + 8 ff payload
  // bytes; interner_delta_tests.rs lines 58-61 boundary grid).
  // Recount #1: 1 + 2 + 9 = 13. Recount #2: 26 hex digits, even.
  { name: 'interner-delta-epoch-u64max', type: 'InternerDelta', expected: {
      epoch: 18446744073709551615n,
      entries: [],
    } },
];
