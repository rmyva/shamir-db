/**
 * Unit tests for the slimmed `FieldMap` (FK1-D task #2333).
 *
 * The legacy epoch/populated/applyDump/applyDelta/missingNames surface and
 * the `InternerCacheRegistry` bootstrap were deleted with the legacy
 * interner path: the map is now filled ONLY from server-delivered
 * dictionaries (`DictionaryCache.applySnapshots` and the sparse op-61 touch
 * merge). The pinned invariants are the ones the dictionary cache relies
 * on: bidirectional lookup, idempotence and first-mapping-wins.
 */

import { describe, it, expect } from 'vitest';
import { FieldMap } from '../dictionary/field-map.js';

describe('FieldMap', () => {
  it('stores name→id and id→name', () => {
    const fm = new FieldMap();
    fm.insertEntry('age', 1n);
    expect(fm.getId('age')).toBe(1n);
    expect(fm.getName(1n)).toBe('age');
  });

  it('first-writer-wins on name collision (forward direction)', () => {
    const fm = new FieldMap();
    fm.insertEntry('dup', 10n);
    fm.insertEntry('dup', 99n); // conflict — different id
    // Forward direction: first mapping kept (name → id = 10, not 99).
    expect(fm.getId('dup')).toBe(10n);
    // Reverse for id 10 is correctly 'dup'.
    expect(fm.getName(10n)).toBe('dup');
    // id 99 is a NEW id in the reverse map (idToName had no entry for 99
    // before the second call), so it gets 'dup' as the name. This is a
    // server contract violation scenario — the server should never reassign
    // an id — and the cache simply records both facts and keeps the first
    // name-to-id mapping stable. The critical invariant is that
    // getId('dup') remains 10n.
    expect(fm.getId('dup')).toBe(10n);
  });

  it('is idempotent for the same (name, id) pair', () => {
    const fm = new FieldMap();
    fm.insertEntry('foo', 7n);
    fm.insertEntry('foo', 7n);
    expect(fm.size()).toBe(1);
    expect(fm.getId('foo')).toBe(7n);
  });

  it('keeps the first id→name mapping on id collision', () => {
    const fm = new FieldMap();
    fm.insertEntry('a', 5n);
    fm.insertEntry('b', 5n); // conflict — same id, different name
    expect(fm.getName(5n)).toBe('a');
    expect(fm.getId('b')).toBe(5n);
  });

  it('getId returns undefined for uncached names', () => {
    const fm = new FieldMap();
    expect(fm.getId('nope')).toBeUndefined();
  });

  it('getName returns undefined for uncached ids', () => {
    const fm = new FieldMap();
    expect(fm.getName(42n)).toBeUndefined();
  });

  it('round-trip: name→id→name', () => {
    const fm = new FieldMap();
    fm.insertEntry('email', 300n);
    expect(fm.getName(fm.getId('email') as bigint)).toBe('email');
  });

  it('the numeric-string spelling is NEVER parsed into an id (§9.4 guard)', () => {
    const fm = new FieldMap();
    fm.insertEntry('42', 9n);
    // "42" resolves to the field whose NAME is "42"; ids come ONLY from
    // server responses, never from parsing a spelling.
    expect(fm.getId('42')).toBe(9n);
    expect(fm.getId('unregistered')).toBeUndefined();
  });
});
