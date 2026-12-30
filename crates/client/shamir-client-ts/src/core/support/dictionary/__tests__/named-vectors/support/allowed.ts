/**
 * Where `fromNamedReply` may differ from the numeric executor. What is not
 * named here has to be equal, a `bigint` from a `number` included.
 *
 * No row has the limits of `durability` in a `status`: the executor gives them
 * as `bigint`, a named reply as `number` up to 2^53. Their type allows both.
 */

type Members = Record<string, unknown>;

const KEY_VIEW = ['created_at_ns', 'revoked_at_ns', 'credential_version'];

/**
 * Members that are a `bigint` whatever their size. The executor leaves this to
 * the methods of the client (`listActivity`, `listAuthKeys`,
 * `waitForVisibility`), and there is no method for a named reply.
 */
const WIDENED: Readonly<Record<string, readonly string[]>> = {
  activity_page: [
    'session_handle', 'created_at_ns', 'idle_ns', 'request_exec_id', 'elapsed_ns',
    'tx_handle', 'cursor_id', 'pinned_version', 'open_ns',
  ],
  auth_keys_listed: KEY_VIEW,
  auth_key_added: KEY_VIEW,
  auth_key_enrollment_challenge: ['expires_at_ns'],
  visibility_observed: ['version'],
};

function widened(value: unknown, members: readonly string[]): unknown {
  if (Array.isArray(value)) return value.map((item) => widened(item, members));
  if (typeof value !== 'object' || value === null || value instanceof Uint8Array) return value;
  return Object.fromEntries(Object.entries(value).map(([name, member]) =>
    [name, members.includes(name) && typeof member === 'number' ? BigInt(member) : widened(member, members)]));
}

/** What `fromNamedReply` has to give where the executor gives `answer`. */
export function expectedFrom(answer: unknown): unknown {
  // A row has the refused fields as the client throws them; the server writes them as `details`.
  const { faults, ...members } = answer as Members;
  const kind = String(members['kind']);
  if (kind === 'error') return members;
  if (faults !== undefined) throw new TypeError(`${kind} has no refused fields`);
  return Object.hasOwn(WIDENED, kind) ? widened(members, WIDENED[kind]!) : members;
}
