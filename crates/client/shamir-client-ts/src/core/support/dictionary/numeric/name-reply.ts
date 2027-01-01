/**
 * Turns a decoded numeric batch reply or push payload into the public one: field ids to
 * names, output slots to labels, admin arrays and typed replies to records.
 * Mutates the response in place (checked grants ride on it out of band).
 *
 * PLATFORM-AGNOSTIC.
 */

import { ShamirDbError } from '../../errors.js';
import { sliceCodec } from '../../wire-dict/adapters/slice-codec.js';
import { assignBodySlots } from '../../wire-dict/adapters/impl/c4d/bridge/lower-batch.js';
import { projectDbReply, projectQueryResult } from '../../wire-dict/adapters/impl/c4d/bridge/project-result.js';
import type { SubscriptionData } from '../../wire-dict/adapters/impl/c4k/subscription/data.js';
import { wireFaultLabel } from '../../wire-dict/primitives/fault-codes.js';
import { StrictReader, type WireValue } from '../../wire-dict/primitives/reader.js';
import { REQUEST_DEPTH_BUDGET } from '../../wire-dict/primitives/slice-depth.js';
import { WireWriter } from '../../wire-dict/primitives/writer.js';
import type { DictionaryCache } from '../dictionary-cache.js';
import { setNamed } from '../field-map.js';
import { keepBigInt } from '../../../visibility/positions.js';
import { planBatch, type AliasPlan, type BatchPlan, type PushPlan } from './request-plan.js';
import { adminRecord, typedRecord } from './service-records.js';

type Rec = Record<string, unknown>;

interface Entry {
  readonly key: unknown;
  readonly value: unknown;
}

function isRec(value: unknown): value is Rec {
  return typeof value === 'object' && value !== null && !Array.isArray(value) && !(value instanceof Uint8Array);
}

function entriesOf(value: unknown): readonly Entry[] | undefined {
  if (!isRec(value) || !Array.isArray(value['entries'])) return undefined;
  const entries = value['entries'] as unknown[];
  return entries.every((e) => isRec(e) && 'key' in e && 'value' in e) ? (entries as Entry[]) : undefined;
}

function idOfKey(key: unknown): bigint | undefined {
  if (typeof key === 'bigint') return key;
  if (typeof key === 'number') return BigInt(key);
  if (key instanceof Uint8Array) return key.reduceRight((id, byte) => (id << 8n) | BigInt(byte), 0n);
  return undefined;
}

export class ReplyNamer {
  private readonly refreshed = new Set<string>();

  constructor(
    private readonly db: string,
    private readonly cache: DictionaryCache,
    /** One op-60 dump of a repo of `db`, applied to the cache. */
    private readonly refresh: (repo: string) => Promise<void>,
    /**
     * Repo -> incarnation the ids belong to: what the request declared, else
     * the first one that named an id. Shared by the pushes of a subscription.
     */
    private readonly pinned: Map<string, Uint8Array> = new Map(),
  ) {}

  /** Another dictionary must never name these ids. */
  private holdPin(repo: string): void {
    const cached = this.cache.incarnationOf(this.db, repo);
    if (cached === undefined) return;
    const pinned = this.pinned.get(repo);
    if (pinned === undefined) {
      this.pinned.set(repo, cached);
    } else if (pinned.some((byte, i) => byte !== cached[i])) {
      throw new ShamirDbError('decode',
        `repo ${this.db}.${repo} was replaced; the reply belongs to the replaced dictionary`);
    }
  }

  /** The spelling of one field id; one op-60 refresh, then fail closed. */
  private async name(repo: string, id: bigint): Promise<string> {
    this.holdPin(repo);
    let name = this.cache.fieldMap(this.db, repo)?.getName(id);
    if (name === undefined && !this.refreshed.has(repo)) {
      this.refreshed.add(repo);
      await this.refresh(repo);
      this.holdPin(repo);
      name = this.cache.fieldMap(this.db, repo)?.getName(id);
    }
    if (name === undefined) {
      throw new ShamirDbError('decode', `field id ${id} is not in the dictionary of ${this.db}.${repo}`);
    }
    return name;
  }

  /** The names of a refused field path, by the pinned dictionary only. */
  async fields(repo: string, ids: readonly (number | bigint)[]): Promise<string[] | undefined> {
    try {
      const out: string[] = [];
      for (const id of ids) out.push(await this.name(repo, BigInt(id)));
      return out;
    } catch {
      // Replaced, unknown or not readable: the ids stay, the refusal matters.
      return undefined;
    }
  }

  /** A decoded `DVal` tree in its public form. */
  private async value(repo: string, raw: unknown): Promise<unknown> {
    if (Array.isArray(raw)) {
      const out: unknown[] = [];
      for (const item of raw) out.push(await this.value(repo, item));
      return out;
    }
    if (isRec(raw) && typeof raw['f64'] === 'number' && Object.keys(raw).length === 1) return raw['f64'];
    const entries = entriesOf(raw);
    if (entries === undefined) return raw;
    const out: Rec = {};
    for (const entry of entries) {
      const id = idOfKey(entry.key);
      const key = id === undefined ? String(entry.key) : await this.name(repo, id);
      setNamed(out, key, await this.value(repo, entry.value));
    }
    return out;
  }

  private async path(repo: string, ids: unknown): Promise<unknown> {
    if (!Array.isArray(ids)) return ids;
    const out: string[] = [];
    for (const id of ids) out.push(await this.name(repo, BigInt(id as number | bigint)));
    return out;
  }

  /** Service payload numbers follow the named decode: safe integers as numbers. */
  private async service(repo: string, raw: unknown, member = ''): Promise<unknown> {
    if (typeof raw === 'bigint') {
      return raw <= BigInt(Number.MAX_SAFE_INTEGER) && raw >= BigInt(Number.MIN_SAFE_INTEGER) ? Number(raw) : raw;
    }
    if (Array.isArray(raw)) {
      const out: unknown[] = [];
      for (const item of raw) {
        out.push(member === 'schema' ? await this.rule(repo, item) : await this.service(repo, item));
      }
      return out;
    }
    if (!isRec(raw)) return raw;
    const out: Rec = {};
    for (const [key, item] of Object.entries(raw)) {
      // A member the server names: a plain assignment of `__proto__` would
      // replace the prototype of `out` (or silently drop the key).
      setNamed(out, key, await this.service(repo, item, key));
    }
    return out;
  }

  /** One `FieldRuleDto` of a schema receipt. */
  private async rule(repo: string, raw: unknown): Promise<unknown> {
    if (!isRec(raw)) return raw;
    const out: Rec = {};
    for (const [key, item] of Object.entries(raw)) {
      if (item === null || item === false && (key === 'keyset_safe' || key.startsWith('auto_now'))) continue;
      // Same `__proto__` rule as `service`: the keys arrive from the server.
      if (key === 'path') setNamed(out, key, await this.path(repo, item));
      else if (key === 'compare' && isRec(item)) setNamed(out, key, { ...item, other: await this.path(repo, item['other']) });
      else if (key === 'foreign_key' && isRec(item)) {
        const field = await this.path(repo, item['ref_field']);
        setNamed(out, key, { ...item, ref_field: Array.isArray(field) && field.length === 1 ? field[0] : field });
      } else if ((key === 'min' || key === 'max') && isRec(item)) setNamed(out, key, await this.service(repo, item['0']));
      else if (key === 'default' && isRec(item) && item['variant'] === 'Null') setNamed(out, key, null);
      else if (key === 'default' && isRec(item) && 'value' in item) setNamed(out, key, item['value']);
      else setNamed(out, key, await this.service(repo, item));
    }
    return out;
  }

  async record(plan: AliasPlan, record: unknown): Promise<unknown> {
    if (!isRec(record)) return record;
    if (typeof record['typedReply'] === 'number') {
      const named = typedRecord(record, plan.request);
      return named === record ? record : this.service(plan.repo, named);
    }
    const id = typeof record['id'] === 'string' ? { _id: record['id'] } : {};
    if (record['rowKind'] === 'full') {
      return { ...id, ...(await this.value(plan.repo, record['value']) as Rec) };
    }
    if (record['rowKind'] === 'projection') {
      const out: Rec = { ...id };
      for (const entry of entriesOf(record['values']) ?? []) {
        const slot = Number(entry.key);
        const label = plan.labels?.get(slot);
        if (label === undefined) throw new ShamirDbError('decode', `reply carries the unknown output slot ${slot}`);
        setNamed(out, label, await this.value(plan.repo, entry.value));
      }
      return out;
    }
    if (record['rowKind'] === 'result') {
      const value = await this.value(plan.repo, record['value']);
      return (Array.isArray(value) ? adminRecord(plan.op, plan.request, value) : undefined) ?? value;
    }
    return record;
  }

  async result(plan: AliasPlan, result: Rec): Promise<void> {
    const records = result['records'];
    if (Array.isArray(records)) {
      for (let i = 0; i < records.length; i += 1) records[i] = await this.record(plan, records[i]);
    }
    const value = result['value'];
    if (value === undefined) return;
    if (plan.op === 'batch') result['value'] = await this.body(plan.body, value);
    else if (plan.op === 'for_each' && Array.isArray(value)) {
      const iterations: unknown[] = [];
      for (const iteration of value) iterations.push(await this.body(plan.body, iteration));
      result['value'] = iterations;
    } else if (plan.op === 'call') result['value'] = await this.value(plan.repo, value);
  }

  /** A nested body: raw slot-keyed `QueryResult` maps to aliased results. */
  private async body(plan: BatchPlan | undefined, raw: unknown): Promise<unknown> {
    const entries = entriesOf(raw) ?? (isRec(raw) && Object.keys(raw).length === 0 ? [] : undefined);
    if (plan === undefined || entries === undefined) return raw;
    const aliases = [...plan.keys()];
    const out: Rec = {};
    for (const entry of entries) {
      const alias = aliases[Number(entry.key)];
      if (alias === undefined) throw new ShamirDbError('decode', `nested reply slot ${String(entry.key)} is unknown`);
      const writer = new WireWriter();
      writer.writeValue(entry.value as WireValue);
      const decoded = sliceCodec().read(new StrictReader(writer.finish()), 'QueryResult', REQUEST_DEPTH_BUDGET);
      const result = projectQueryResult(decoded) as Rec;
      await this.result(plan.get(alias) as AliasPlan, result);
      out[alias] = result;
    }
    return out;
  }

  /** One decoded push payload of the subscription `plan` describes. */
  async push(data: SubscriptionData, plan: PushPlan): Promise<Rec> {
    if (data.variant === 'reactive-error') {
      const code = wireFaultLabel(data.error) ?? String(data.error.code);
      return { variant: data.variant, code };
    }
    if (data.variant === 'reactive-success') {
      const response = projectDbReply({ kind: 'batch', response: data.response })['response'] as Rec;
      if (plan.reactive === undefined) return { variant: data.variant, response };
      const { slotToAlias } = assignBodySlots(plan.reactive);
      const results = Object.fromEntries(Object.entries(response['results'] as Rec)
        .map(([slot, item]) => [slotToAlias.get(slot) ?? slot, item]));
      await this.batch(planBatch(plan.reactive), results);
      return { variant: data.variant, response: { ...response, results } };
    }
    const repo = plan.repos[Number(data.sourceOrdinal)];
    if (repo === undefined) {
      throw new ShamirDbError('decode', `push names the unknown source ${data.sourceOrdinal}`);
    }
    return keepBigInt({
      variant: data.variant,
      table: data.table,
      op: data.op,
      key: await this.value(repo, data.key),
      ...(data.variant === 'records' && data.valuePresent ? { value: await this.value(repo, data.value) } : {}),
      commitVersion: data.commitVersion,
      sourceOrdinal: data.sourceOrdinal,
      ...(data.incarnation === undefined ? {} : { incarnation: data.incarnation }),
    }, ['commitVersion']);
  }

  async batch(plan: BatchPlan, results: unknown): Promise<void> {
    if (!isRec(results)) return;
    for (const [alias, result] of Object.entries(results)) {
      const aliasPlan = plan.get(alias);
      if (aliasPlan !== undefined && isRec(result)) await this.result(aliasPlan, result);
    }
  }
}
