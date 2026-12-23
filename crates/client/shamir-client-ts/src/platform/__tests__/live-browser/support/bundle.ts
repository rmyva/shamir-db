/**
 * The page's modules as an application's bundler ships them: one file, no
 * import map and no setting for the client. `vite` comes with `vitest`.
 */

import * as path from 'node:path';
import { fileURLToPath } from 'node:url';
import { build } from 'vite';

const PACKAGE_DIR = fileURLToPath(new URL('../../../../../', import.meta.url));
const PAGE_DIR = fileURLToPath(new URL('../page/', import.meta.url));

/** Write `bundle.js` into `outDir`. */
export async function bundlePage(outDir: string): Promise<void> {
  await build({
    configFile: false,
    root: PAGE_DIR,
    publicDir: false,
    logLevel: 'warn',
    resolve: { alias: { '@shamir/client/browser': path.join(PACKAGE_DIR, 'src', 'browser.ts') } },
    build: {
      outDir,
      emptyOutDir: false,
      rollupOptions: {
        input: path.join(PAGE_DIR, 'scenarios.js'),
        output: { entryFileNames: 'bundle.js', inlineDynamicImports: true },
      },
    },
  });
}
