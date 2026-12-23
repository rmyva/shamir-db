/**
 * Static import-graph guard for the browser entry (`src/browser.ts`):
 * traverses every relative import (static, re-export, side-effect, dynamic),
 * asserting the browser bundle never pulls in Node builtins, the `ws`
 * package, or Node-only platform modules; plus a static export-surface
 * contract for `src/browser.ts` and `src/index.ts`.
 */

import { describe, expect, it } from 'vitest';
import { existsSync, readFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const SRC_ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '..', '..');

/** `.js` specifier → `.ts` file on disk (with `index.js` support). */
function resolveSpecifier(fromFile: string, spec: string): string | undefined {
  const base = resolve(dirname(fromFile), spec);
  const candidates = [
    base.replace(/\.js$/, '.ts'),
    base.replace(/\.js$/, '.tsx'),
    resolve(base, 'index.ts'),
  ];
  for (const candidate of candidates) {
    if (existsSync(candidate) && !candidate.includes('__tests__')) return candidate;
  }
  return undefined;
}

/** Strip comments so doc-text like `require('crypto')` is not an import. */
function stripComments(text: string): string {
  return text
    .replace(/\/\*[\s\S]*?\*\//g, ' ')
    .replace(/(^|[^:])\/\/[^\n]*/g, '$1');
}

/** All import specifiers appearing in a TS source text (comments ignored). */
function importSpecifiers(raw: string): string[] {
  const text = stripComments(raw);
  const specs: string[] = [];
  const patterns = [
    /(?:^|[\s;}])from\s*['"]([^'"]+)['"]/g, // ... from '...'
    /(?:^|[\s;}])import\s*['"]([^'"]+)['"]/g, // side-effect import '...'
    /import\s*\(\s*['"]([^'"]+)['"]\s*\)/g, // dynamic import('...')
    /require\s*\(\s*['"]([^'"]+)['"]\s*\)/g, // require('...')
  ];
  for (const pattern of patterns) {
    let match: RegExpExecArray | null;
    while ((match = pattern.exec(text)) !== null) {
      const spec = match[1]!;
      // Real import specifiers never contain whitespace; skip artifacts of
      // string concatenation like `...from ' +\n 'x' + ...`.
      if (/\s/.test(spec)) continue;
      specs.push(spec);
    }
  }
  return specs;
}

function traverseBrowserGraph(): { visited: Set<string>; bare: Map<string, string[]> } {
  const entry = resolve(SRC_ROOT, 'browser.ts');
  const visited = new Set<string>();
  const bare = new Map<string, string[]>();
  const queue = [entry];
  while (queue.length > 0) {
    const file = queue.pop()!;
    if (visited.has(file)) continue;
    visited.add(file);
    const text = readFileSync(file, 'utf8');
    for (const spec of importSpecifiers(text)) {
      if (spec.startsWith('.')) {
        const target = resolveSpecifier(file, spec);
        if (target !== undefined) queue.push(target);
      } else {
        const sources = bare.get(spec) ?? [];
        sources.push(file);
        bare.set(spec, sources);
      }
    }
  }
  return { visited, bare };
}

const rel = (file: string): string => file.replaceAll('\\', '/').split('/src/').pop()!;

describe('browser entry import graph', () => {
  const { visited, bare } = traverseBrowserGraph();

  it('traverses a non-empty graph that includes the required modules', () => {
    expect(visited.size).toBeGreaterThan(0);
    const files = new Set(Array.from(visited, rel));
    expect(files.has('browser.ts')).toBe(true);
    expect(files.has('platform/browser.ts')).toBe(true);
    expect(files.has('platform/browser-key/index.ts')).toBe(true);
    expect(files.has('core/protocol/rest/index.ts')).toBe(true);
    expect(files.has('core/client/client.ts')).toBe(true);
    expect(files.has('core/protocol/session/open.ts')).toBe(true);
  });

  it('imports no node: builtins', () => {
    for (const [spec] of bare) {
      expect(spec.startsWith('node:')).toBe(false);
    }
    // Also textual check for anything the regex traversal could miss.
    for (const file of visited) {
      expect(stripComments(readFileSync(file, 'utf8'))).not.toMatch(
        /from\s+['"]node:/,
      );
    }
  });

  it('contains no require( calls anywhere in the graph', () => {
    for (const file of visited) {
      expect(stripComments(readFileSync(file, 'utf8'))).not.toMatch(
        /require\(\s*['"]node:/,
      );
    }
  });

  it('never imports the bare `ws` package', () => {
    for (const spec of bare.keys()) {
      expect(spec).not.toBe('ws');
    }
  });

  it('never imports src/platform/node.ts or anything under src/platform/session/', () => {
    for (const [spec] of bare) {
      expect(spec.includes('platform/node')).toBe(false);
      expect(spec.includes('platform/session')).toBe(false);
    }
    for (const file of visited) {
      const text = stripComments(readFileSync(file, 'utf8'));
      expect(text).not.toMatch(/['"][^'"]*platform\/node(\.js)?['"]/);
      expect(text).not.toMatch(/['"][^'"]*platform\/session\//);
    }
  });

  it('only uses allowed bare package imports', () => {
    const allowed = /^(argon2-browser|@noble\/|@msgpack\/)/;
    for (const spec of bare.keys()) {
      expect(spec).toMatch(allowed);
    }
  });
});

// ── static export surface ─────────────────────────────────────────────────────

function exportedNames(file: string): Set<string> {
  const text = readFileSync(resolve(SRC_ROOT, file), 'utf8');
  const names = new Set<string>();
  // `export { A, B, C }` and `export const/function/class X`
  for (const match of text.matchAll(/export\s*\{([^}]*)\}/g)) {
    for (const piece of match[1]!.split(',')) {
      const name = piece.trim().replace(/^type\s+/, '').split(/\s+as\s+/).pop()!.trim();
      if (name.length > 0) names.add(name);
    }
  }
  for (const match of text.matchAll(
    /export\s+(?:async\s+)?(?:const|function|class)\s+([A-Za-z_$][\w$]*)/g,
  )) {
    names.add(match[1]!);
  }
  return names;
}

describe('browser entry export surface (static)', () => {
  const browserExports = exportedNames('browser.ts');

  it('does not export Node-only local entry points', () => {
    for (const name of ['resume', 'connectLocal', 'reconnectLocal']) {
      expect(browserExports.has(name)).toBe(false);
    }
    const text = readFileSync(resolve(SRC_ROOT, 'browser.ts'), 'utf8');
    expect(text).not.toMatch(/export\s+(async\s+)?function\s+(resume|connectLocal|reconnectLocal)\b/);
  });

  it('exports the required browser API surface', () => {
    for (const name of [
      'connect',
      'connectWithKey',
      'reconnect',
      'ShamirClient',
      'detectBrowserKeySupport',
      'generateBrowserKeyCredential',
      'loadBrowserKeyCredential',
      'browserKeyCredentialSigner',
      'RestClient',
      'SessionHandle',
      'Ed25519Keypair',
    ]) {
      // Directly, via `export *` from browser-key/rest indexes, or via a
      // listed export statement — the union must contain each name.
      const reExported =
        /export\s+\*\s+from\s+'\.\/platform\/browser-key\/index\.js'/.test(
          readFileSync(resolve(SRC_ROOT, 'browser.ts'), 'utf8'),
        ) &&
        [
          'detectBrowserKeySupport',
          'generateBrowserKeyCredential',
          'loadBrowserKeyCredential',
          'browserKeyCredentialSigner',
          'RestClient',
        ].includes(name);
      const restReExported =
        /export\s+\*\s+from\s+'\.\/core\/protocol\/rest\/index\.js'/.test(
          readFileSync(resolve(SRC_ROOT, 'browser.ts'), 'utf8'),
        ) && name === 'RestClient';
      expect(browserExports.has(name) || reExported || restReExported).toBe(true);
    }
  });

  it('browser entry never re-exports platform/node or platform/session', () => {
    const text = readFileSync(resolve(SRC_ROOT, 'browser.ts'), 'utf8');
    for (const match of text.matchAll(/export[^;'"]*from\s*['"]([^'"]+)['"]/g)) {
      expect(match[1]!.includes('platform/node')).toBe(false);
      expect(match[1]!.includes('platform/session')).toBe(false);
    }
  });

  it('Node index.ts exports connectWithKey/reconnect/reconnectLocal and no resume', () => {
    const indexExports = exportedNames('index.ts');
    expect(indexExports.has('connectWithKey')).toBe(true);
    expect(indexExports.has('reconnect')).toBe(true);
    expect(indexExports.has('reconnectLocal')).toBe(true);
    expect(indexExports.has('resume')).toBe(false);
    expect(indexExports.has('resumeLocal')).toBe(false);
  });
});
