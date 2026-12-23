/**
 * The browser example of `CLIENT_BROWSER.md` is the code of the live browser
 * test's page: this pins the two together.
 */

import { describe, expect, it } from 'vitest';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

import * as browserEntry from '../../browser.js';

const read = (relative: string): string =>
  readFileSync(fileURLToPath(new URL(relative, import.meta.url)), 'utf8').replace(/\r\n/g, '\n');

const doc = read('../../../../../../docs/guide-docs/client-server-protocol-spec/CLIENT_BROWSER.md');

describe('CLIENT_BROWSER.md', () => {
  it.each(['example.js', 'argon2-shim.js'])('shows page/%s of the live browser test', (file) => {
    expect(doc).toContain('```javascript\n' + read(`./live-browser/page/${file}`) + '```\n');
  });

  it.each(['example.js', 'scenarios.js'])('page/%s imports only what the browser entry exports', (file) => {
    const source = read(`./live-browser/page/${file}`);
    const imported = /import \{([^}]*)\} from '@shamir\/client\/browser';/.exec(source)![1]!;
    for (const name of imported.split(',').map((part) => part.trim()).filter(Boolean)) {
      expect(Object.keys(browserEntry)).toContain(name);
    }
  });
});
