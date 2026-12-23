/**
 * Per-repo pinned field dictionary for the migration checksum — TypeScript
 * mirror of
 * `crates/query/shamir-query-types/src/admin/types/schema_migration/canonical/dictionary.rs`
 * (`PinnedFieldDictionary` / `MigrationDictionaries`, FK1 §11: the canonical
 * semantic checksum is computed against the operation's pinned dictionary,
 * never against the new wire bytes).
 *
 * TS payload paths are authored SPELLINGS (the numeric id lowering happens at
 * submission encoding), so the canonical encoder uses the dictionary in the
 * REVERSE direction of Rust: every path segment of a DDL field-path operation
 * must be pinned in the operation's repo dictionary before it enters the
 * canonical bytes, and the emitted byte is the spelling — identical to the
 * Rust bytes where Rust resolves id → spelling over the same pin.
 *
 * All failures are typed `MigrationError('canonical', …)`.
 *
 * PLATFORM-AGNOSTIC.
 */

import { MigrationError } from '../client/error.js';
import { Encoder } from './encoder.js';

function fail(message: string): never {
  throw new MigrationError('canonical', message);
}

const U64_MAX = 0xffff_ffff_ffff_ffffn;

/** Normalize a field id (`number | bigint`) to `bigint`, refusing invalid ids. */
function toFieldId(id: number | bigint): bigint {
  const n = typeof id === 'number' ? BigInt(id) : id;
  if (typeof id === 'number' && !Number.isSafeInteger(id)) {
    fail(`canonical dictionary entry must use a nonzero field id: ${String(id)}`);
  }
  if (n <= 0n || n > U64_MAX) {
    fail('canonical dictionary entry must use a nonzero field id');
  }
  return n;
}

/**
 * Reverse view of one repository's published dictionary: id → spelling.
 * Mirrors Rust `PinnedFieldDictionary` (`from_pairs`, `insert` refusing id 0,
 * `resolve`, `resolve_path`).
 */
export class PinnedFieldDictionary {
  private readonly names = new Map<bigint, string>();
  private readonly spellings = new Set<string>();
  /** Reverse view (spelling → FieldId) for the numeric wire lowering. */
  private readonly idsByName = new Map<string, bigint>();

  /** Pin dump pairs `[(FieldId, spelling)]`; id 0 is refused. */
  static fromPairs(pairs: readonly (readonly [number | bigint, string])[]): PinnedFieldDictionary {
    const dictionary = new PinnedFieldDictionary();
    for (const [id, name] of pairs) dictionary.insert(id, name);
    return dictionary;
  }

  /** Pin one id → spelling entry; id 0 is refused. */
  insert(id: number | bigint, name: string): this {
    const fieldId = toFieldId(id);
    this.names.set(fieldId, name);
    this.spellings.add(name);
    this.idsByName.set(name, fieldId);
    return this;
  }

  /** Canonical semantic spelling of one id-addressed path segment. */
  resolve(id: number | bigint): string {
    const name = this.names.get(toFieldId(id));
    if (name === undefined) {
      fail(`field id ${toFieldId(id).toString()} is missing from the pinned repository dictionary`);
    }
    return name;
  }

  /** Canonical semantic spellings of one id-addressed path, root to leaf. */
  resolvePath(path: readonly (number | bigint)[]): string[] {
    return path.map((id) => this.resolve(id));
  }

  /**
   * TS-side reverse check: is this authored spelling pinned in the
   * dictionary? The canonical encoder refuses any DDL path segment that is
   * not pinned (fail closed), mirroring Rust's missing-id refusal.
   */
  hasSpelling(name: string): boolean {
    return this.spellings.has(name);
  }

  /** Refuse unless the authored spelling is pinned (fail closed). */
  requireSpelling(name: string): string {
    if (!this.spellings.has(name)) {
      fail(
        `field spelling ${JSON.stringify(name)} is not pinned in the repository dictionary`,
      );
    }
    return name;
  }

  /**
   * The pinned FieldId of one authored spelling — the numeric wire's
   * `IdPath` segments are UNSIGNED FIELD IDS, never semantic names
   * (`field_path.rs`; the c4d `u64-array` terminal refuses a string
   * segment). Fail closed on an unpinned spelling, mirroring
   * `requireSpelling`.
   */
  idOf(name: string): bigint {
    const id = this.idsByName.get(name);
    if (id === undefined) {
      fail(
        `field spelling ${JSON.stringify(name)} is not pinned in the repository dictionary`,
      );
    }
    return id;
  }
}

/**
 * Dictionaries pinned per repository for one canonical checksum computation
 * (an operation resolves through the dictionary of its own `repo`). Mirrors
 * Rust `MigrationDictionaries`.
 */
export class MigrationDictionaries {
  private readonly byRepo = new Map<string, PinnedFieldDictionary>();

  /** Pin one repository's dictionary. */
  pin(repo: string, dictionary: PinnedFieldDictionary): this {
    this.byRepo.set(repo, dictionary);
    return this;
  }

  /** The dictionary pinned for `repo`; an unpinned repo refuses closed. */
  forRepo(repo: string): PinnedFieldDictionary {
    const dictionary = this.byRepo.get(repo);
    if (dictionary === undefined) {
      fail(
        `canonical DDL field paths require a pinned repository dictionary for repo ${JSON.stringify(repo)}; numeric FieldIds cannot substitute for historical semantic names`,
      );
    }
    return dictionary;
  }
}

/**
 * `count || path`, LAZY RESOLUTION (mirror of Rust `resolve_path`): an empty
 * path encodes without any pin; a nonempty path pins the operation's repo
 * dictionary only at the first real segment.
 */
export function encodePinnedPath(
  e: Encoder,
  path: readonly string[],
  repo: string | undefined,
  dictionaries: MigrationDictionaries,
): void {
  if (path.length > 0) {
    const dictionary = dictionaries.forRepo(repo ?? 'main');
    e.count(path.length);
    for (const segment of path) e.str(dictionary.requireSpelling(segment));
    return;
  }
  e.count(0);
}

/** `count || path*` over lazily pinned paths (mirror of Rust `encode_paths`). */
export function encodePinnedPaths(
  e: Encoder,
  paths: readonly string[][],
  repo: string | undefined,
  dictionaries: MigrationDictionaries,
): void {
  e.count(paths.length);
  for (const path of paths) encodePinnedPath(e, path, repo, dictionaries);
}
