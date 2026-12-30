/**
 * An application that does not use the named form does not ship it: a bundler
 * leaves it out of the browser entry. `vite` comes with `vitest`.
 */

import { isAbsolute } from 'node:path';
import { fileURLToPath } from 'node:url';
import { build } from 'vite';
import { describe, expect, it } from 'vitest';

const BROWSER = fileURLToPath(new URL('../../../../browser.ts', import.meta.url)).replaceAll('\\', '/');
const ENTRY = 'application-entry';

/** The files of the package a bundler keeps code of for an application that uses `names`. */
async function shipped(...names: string[]): Promise<string[]> {
  const result = await build({
    configFile: false,
    logLevel: 'error',
    plugins: [{
      name: 'application',
      enforce: 'pre',
      resolveId: (id) => (id === ENTRY ? id : undefined),
      load: (id) => (id === ENTRY
        ? `import { ${names.join(', ')} } from ${JSON.stringify(BROWSER)};\nconsole.log(${names.join(', ')});`
        : undefined),
    }],
    build: {
      write: false,
      minify: false,
      target: 'es2022',
      rollupOptions: {
        input: ENTRY,
        // The dependencies are not under test.
        external: (id) => id !== ENTRY && !/^[.\0]/.test(id) && !isAbsolute(id),
      },
    },
  });
  const outputs = [result].flat().flatMap((one) => ('output' in one ? one.output : []));
  return outputs.flatMap((chunk) => (chunk.type === 'chunk' ? Object.entries(chunk.modules) : []))
    .filter(([, module]) => module.renderedLength > 0)
    .map(([id]) => id.replaceAll('\\', '/'));
}

const isNamedForm = (file: string): boolean => file.includes('/builders/named/');

describe('a bundle of the browser entry', () => {
  it('has the named form when it is used', async () => {
    const files = (await shipped('toNamedRequest', 'fromNamedReply')).filter(isNamedForm);
    expect(files.map((file) => file.split('/').pop())).toEqual(expect.arrayContaining(['to-named.ts', 'from-named.ts']));
  });

  it('has nothing of it when it is not', async () => {
    const files = await shipped('ShamirClient', 'connect', 'Batch', 'Query');
    expect(files.some((file) => file.endsWith('/builders/write/batch.ts'))).toBe(true);
    expect(files.filter(isNamedForm)).toEqual([]);
  });
});
