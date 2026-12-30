/**
 * Where `fromNamedReply` may differ from the numeric executor. What is not
 * named here has to be equal, a `bigint` from a `number` included.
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

interface Fault {
  readonly code: string;
  readonly fields: readonly string[];
}

/** The refused fields of a refusal, and its message without them. */
function refused(refusal: Members): { readonly words: string; readonly faults: readonly Fault[] } {
  const message = String(refusal['message']);
  const faults = (refusal['faults'] ?? []) as readonly Fault[];
  return { words: faults.length === 0 ? message : message.slice(0, message.indexOf(`: ${faults[0]!.code}`)), faults };
}

/**
 * The reply of a row as the server writes it. A row has the refused fields as
 * the client throws them; the server gives them as `details` with names.
 */
export function asWritten(row: unknown): unknown {
  const { faults: _, ...members } = row as Members;
  const { words, faults } = refused(row as Members);
  if (faults.length === 0) return row;
  return { ...members, message: words, details: faults.map(({ code, fields }) => ({ code, path: fields })) };
}

/** What `fromNamedReply` has to give where the executor gives `answer`. */
export function expectedFrom(answer: unknown): unknown {
  const members = answer as Members;
  const kind = String(members['kind']);
  const { words, faults } = refused(members);
  if (faults.length > 0) {
    // A named reply has no ids: the names stand in the message, too.
    const fields = faults.map(({ code, fields: path }) => `${code} path=[${path.join(',')}]`);
    return {
      ...members,
      message: `${words}: ${fields.join('; ')}`,
      faults: faults.map(({ code, fields: names }) => ({ code, fields: names })),
    };
  }
  return Object.hasOwn(WIDENED, kind) ? widened(members, WIDENED[kind]!) : members;
}
