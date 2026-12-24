/**
 * One per-repo bidirectional field-name ↔ FieldId mirror (FK1-D §4, task
 * #2333).
 *
 * The map is filled ONLY from server-delivered dictionaries: the auth_ok
 * snapshots (`DictionaryCache.applySnapshots`) and the sparse op-61 touch
 * replies (`RepoDictionaryScope.touch`). Ids come ONLY from server
 * responses — §9.4 guard: `getId("42")` looks up the spelling "42", it
 * NEVER parses the string into the integer 42n.
 *
 * Insertion is idempotent, first mapping wins: a conflicting re-insert
 * (same name, different id) keeps the FIRST mapping and surfaces the
 * contract violation by refusing to overwrite.
 *
 * PLATFORM-AGNOSTIC.
 */

/**
 * Bidirectional name ↔ id cache for one `(database, repo)`.
 *
 * Primary export of this module; the storage unit behind `DictionaryCache`.
 */
export class FieldMap {
  private readonly nameToId = new Map<string, bigint>();
  private readonly idToName = new Map<bigint, string>();

  /** Number of cached `(name, id)` pairs. */
  size(): number {
    return this.nameToId.size;
  }

  /**
   * Look up the FieldId for a field name. Returns `undefined` if not cached.
   *
   * §9.4 guard: `name` is an opaque STRING. `"42"` resolves to the field
   * whose name is the two characters '4' and '2'; it is NEVER parsed into
   * the integer 42n and used as an id directly. Ids come ONLY from server
   * responses.
   */
  getId(name: string): bigint | undefined {
    return this.nameToId.get(name);
  }

  /** Reverse lookup: id → name. Returns `undefined` if not cached. */
  getName(id: bigint): string | undefined {
    return this.idToName.get(id);
  }

  /**
   * Insert one `(name, id)` pair into both directions. Idempotent:
   * re-inserting an existing pair is a no-op. A conflicting re-insert
   * (same name, different id) keeps the FIRST mapping — ids are stable
   * within one dictionary incarnation, so a conflict indicates a server
   * contract violation; we surface it by keeping the stable first-seen
   * value.
   */
  insertEntry(name: string, id: bigint): void {
    if (!this.nameToId.has(name)) {
      this.nameToId.set(name, id);
    }
    if (!this.idToName.has(id)) {
      this.idToName.set(id, name);
    }
  }
}

/**
 * Set a member whose name comes from the server. A plain assignment of
 * `__proto__` would replace the prototype of `target`, and its fields would
 * then be read as if they belonged to the row.
 */
export function setNamed(target: Record<string, unknown>, name: string, value: unknown): void {
  if (name === '__proto__') {
    Object.defineProperty(target, name, { value, writable: true, enumerable: true, configurable: true });
  } else {
    target[name] = value;
  }
}
