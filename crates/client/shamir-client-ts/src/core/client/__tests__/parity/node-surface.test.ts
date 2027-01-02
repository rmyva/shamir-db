/**
 * The Node package offers every public member and export of this client. Both
 * sides are read from their type declarations; a difference must be listed
 * below with its reason, and a listed difference that is gone must be removed.
 */

import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import ts from 'typescript';
import { describe, expect, it } from 'vitest';

const here = dirname(fileURLToPath(import.meta.url));
const ownEntry = resolve(here, '../../../../index.ts');
const nodeTypes = resolve(here, '../../../../../../shamir-client-node/js/wrapper.d.ts');

/** `node` names what stands for it there, when something of another name does. */
interface Difference {
  why: string;
  node?: string;
}

const staticFactory = (node: string): Difference => ({ node, why: 'a static or instance method of ShamirClient' });
const pureFunction: Difference = { why: 'a pure function, no client needed: imported from @shamir/client' };

const EXPORTS: Record<string, Difference> = {
  connect: staticFactory('ShamirClient.connect'),
  connectLocal: staticFactory('ShamirClient.connectLocal'),
  connectWithKey: staticFactory('ShamirClient.connectKey'),
  connectLocalWithKey: staticFactory('ShamirClient.connectKeyLocal'),
  reconnect: staticFactory('ShamirClient.reconnect'),
  reconnectLocal: staticFactory('ShamirClient.reconnectLocal'),
  Db: { node: 'Database', why: 'client.db(name) builds it' },
  Tx: { node: 'DatabaseTx', why: 'db.tx hands it out' },
  CursorIterator: { node: 'CursorStream', why: 'streamCursor hands it out' },
  SubscriptionHandle: { node: 'LiveSubscription', why: 'runLive and subscribe hand it out' },
  SubscriptionRouter: { node: 'ShamirClient.subscriptions', why: 'client.subscriptions is that router' },
  RestNonceReuseError: { why: 'the caller cannot supply a REST nonce' },
  WebTransportUnavailableError: { why: 'only a browser runtime can lack WebTransport' },
  extractReceipts: pureFunction,
  decodeChangesSince: pureFunction,
  canonicalBatchOp: pureFunction,
  canonicalDbRequest: pureFunction,
};

const secrets: Difference = {
  why: 'session secrets stay in the native client; reconnectState() and reconnect*() resume it',
};

/** `[TypeScript class, Node class or interface, its accepted differences]`. */
const SURFACES: [string, string, Record<string, Difference>][] = [
  ['ShamirClient', 'ShamirClient', {
    connectWithKey: { node: 'connectKey', why: 'connectKey / connectKeyWs / connectKeyLocal' },
    sessionHandle: secrets,
    holderSigner: secrets,
    onUnroutedFrame: { why: 'session frames are read by the native client and never reach JavaScript' },
  }],
  ['RestSession', 'RestSession', {
    open: { why: 'takes the connection: client.openRestSession' },
  }],
  ['Db', 'Database', {}],
  ['Tx', 'DatabaseTx', {}],
  ['CursorIterator', 'CursorStream', {}],
  ['SubscriptionHandle', 'LiveSubscription', {}],
  ['SubscriptionHandle', 'Subscription', {
    decodeData: { why: 'push.data is already decoded' },
    nameData: { why: 'push.data already has field names' },
    onOverflow: { why: 'the next push says how many are gone, in `missed`' },
    maxQueuedEvents: { why: 'native Subscription has a fixed 256-push queue; dropped pushes are reported as missed on the next push via sequence gaps' },
  }],
];

/** Parts of the package that Node takes from it, or that run in the native client. */
const FOREIGN: [RegExp, string][] = [
  [/\/core\/builders\//, 'requests are built with @shamir/client in Node too'],
  [/\/core\/protocol\/rest\/(client|proof)\.ts$/, 'the REST wire protocol runs inside the native client'],
  [/\/session-wire\//, 'session and key material: the native client holds its own'],
];

const program = ts.createProgram([ownEntry, nodeTypes], {
  target: ts.ScriptTarget.ES2022,
  module: ts.ModuleKind.NodeNext,
  moduleResolution: ts.ModuleResolutionKind.NodeNext,
  noEmit: true,
  skipLibCheck: true,
  types: [],
});
const checker = program.getTypeChecker();

/** Every export of a module, by name, followed to its declaration. */
function exportsOf(file: string): Map<string, ts.Symbol> {
  const module = checker.getSymbolAtLocation(program.getSourceFile(file)!)!;
  return new Map(checker.getExportsOfModule(module).map((symbol) => [
    symbol.name,
    symbol.flags & ts.SymbolFlags.Alias ? checker.getAliasedSymbol(symbol) : symbol,
  ]));
}

const own = exportsOf(ownEntry);
const node = exportsOf(nodeTypes);

const isValue = (symbol: ts.Symbol): boolean => (symbol.flags & ts.SymbolFlags.Value) !== 0;

function isPublic(property: ts.Symbol): boolean {
  const name = property.getName();
  if (name.startsWith('#') || name.startsWith('__') || name === 'prototype') return false;
  const declarations = property.getDeclarations() ?? [];
  // The optional `return` and `throw` every library iterator type declares.
  const inherited = declarations.every((d) => program.isSourceFileDefaultLibrary(d.getSourceFile()));
  if (inherited && property.flags & ts.SymbolFlags.Optional) return false;
  return !declarations.some((d) =>
    ts.getCombinedModifierFlags(d) & (ts.ModifierFlags.Private | ts.ModifierFlags.Protected));
}

/** Instance members of a class or interface, and the static ones of a class. */
function members(module: Map<string, ts.Symbol>, name: string): Set<string> {
  const symbol = module.get(name);
  if (symbol === undefined) throw new Error(`no export ${name}`);
  const properties = [...checker.getDeclaredTypeOfSymbol(symbol).getProperties()];
  if (symbol.flags & ts.SymbolFlags.Class) {
    const statics = checker.getTypeOfSymbolAtLocation(symbol, symbol.valueDeclaration!);
    properties.push(...statics.getProperties());
  }
  return new Set(properties.filter(isPublic).map((property) => property.getName()));
}

/** `Type` or `Type.member` of the Node declarations. */
function nodeHas(path: string): boolean {
  const [type, member] = path.split('.') as [string, string?];
  return node.has(type) && (member === undefined || members(node, type).has(member));
}

const foreign = (symbol: ts.Symbol): boolean => {
  const file = symbol.getDeclarations()![0]!.getSourceFile().fileName;
  return FOREIGN.some(([path]) => path.test(file));
};

describe('Node package surface', () => {
  const offered = [...own].filter(([, symbol]) => isValue(symbol) && !foreign(symbol)).map(([name]) => name);
  const nodeValues = new Set([...node].filter(([, symbol]) => isValue(symbol)).map(([name]) => name));

  it('reads both declarations', () => {
    expect(offered).toContain('ShamirClient');
    expect(offered).toContain('ConnectionLostError');
    expect(members(own, 'ShamirClient').size).toBeGreaterThan(50);
    expect(members(node, 'ShamirClient').size).toBeGreaterThan(50);
  });

  it('exports every class and function under the same name', () => {
    expect(offered.filter((name) => !nodeValues.has(name) && !(name in EXPORTS))).toEqual([]);
    expect(Object.keys(EXPORTS).filter((name) => nodeValues.has(name) || !offered.includes(name))).toEqual([]);
    const stands = Object.values(EXPORTS).flatMap((difference) => difference.node ?? []);
    expect(stands.filter((path) => !nodeHas(path))).toEqual([]);
  });

  it.each(SURFACES)('%s: %s has every public member', (ownName, nodeName, differences) => {
    const expected = members(own, ownName);
    const actual = members(node, nodeName);
    expect([...expected].filter((name) => !actual.has(name) && !(name in differences))).toEqual([]);
    expect(Object.keys(differences).filter((name) => actual.has(name) || !expected.has(name))).toEqual([]);
    const stands = Object.values(differences).flatMap((difference) => difference.node ?? []);
    expect(stands.filter((member) => !actual.has(member))).toEqual([]);
  });
});
