import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { test } from 'node:test';
import { checkLinks } from './check-links.mjs';
import { BASE, withBase } from './site.mjs';
import { sync } from './sync.mjs';

function tree(files) {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'site-'));
  for (const [name, text] of Object.entries(files)) {
    fs.mkdirSync(path.dirname(path.join(root, name)), { recursive: true });
    fs.writeFileSync(path.join(root, name), text);
  }
  return root;
}

const guide = 'docs/guide-docs/guide';

test('links, anchors and titles are rewritten; code is left alone', () => {
  const repo = tree({
    [`${guide}/01-queries.md`]: [
      '# Floor 1: `queries`',
      '[next](./02-durability.md#the-wal) [code](../../../src/a.rs) `[kept](./nowhere.md)`',
      '```',
      '[kept](./nowhere.md)',
      '```',
    ].join('\n'),
    [`${guide}/02-durability.md`]: '# Durability\n\n## The WAL\n',
    'src/a.rs': '',
  });
  const out = path.join(repo, 'out');
  assert.deepEqual(sync(repo, out), []);
  const page = fs.readFileSync(path.join(out, 'docs/learn/01-queries.md'), 'utf8');
  assert.match(page, /title: "Floor 1: queries"/);
  assert.ok(page.includes(`](${withBase('/docs/learn/02-durability/#the-wal')})`));
  assert.ok(page.includes('](https://github.com/shamir-db/shamir-db/blob/master/src/a.rs)'));
  assert.equal(page.split('[kept](./nowhere.md)').length, 3);
});

test('a link that leads nowhere is an error', () => {
  const repo = tree({ [`${guide}/01-queries.md`]: '# Q\n[a](./gone.md)\n[b](#gone)\n' });
  const errors = sync(repo, path.join(repo, 'out'));
  assert.equal(errors.length, 2, errors.join('\n'));
});

test('a Russian-only page is flagged in the English tree and plain under /ru/', () => {
  const repo = tree({
    [`${guide}/03-storage.md`]: '# Хранилища\n\nТекст страницы.\n',
    [`${guide}/00-quickstart.md`]: '# Quick start\n\n[storage](./03-storage.md)\n',
    [`${guide}/ru/00-quickstart.md`]: '# Быстрый старт\n\n[хранилища](../03-storage.md)\n',
  });
  const out = path.join(repo, 'out');
  assert.deepEqual(sync(repo, out), []);
  const read = (file) => fs.readFileSync(path.join(out, file), 'utf8');
  assert.match(read('docs/learn/03-storage.md'), /banner:/);
  assert.doesNotMatch(read('ru/docs/learn/03-storage.md'), /banner:/);
  assert.ok(read('ru/docs/start/quickstart.md').includes(`](${withBase('/ru/docs/learn/03-storage/')})`));
  assert.ok(read('docs/start/quickstart.md').includes(`](${withBase('/docs/learn/03-storage/')})`));
});

test('the built site: missing pages, anchors and foreign scripts are found', () => {
  const dist = tree({
    'index.html': `<a href="${BASE}a/#ok">1</a><a href="${BASE}a/#no">2</a><a href="${BASE}b/">3</a><script src="https://example.com/x.js"></script>`,
    'a/index.html': '<h2 id="ok">ok</h2><a href="https://example.com/">out</a>',
  });
  assert.equal(checkLinks(dist).length, 3);
});

test('an internal link without the base is broken, though the page exists', { skip: BASE === '/' }, () => {
  const dist = tree({ 'index.html': '<a href="/a/">root</a>', 'a/index.html': '' });
  assert.deepEqual(checkLinks(dist), [`index.html: outside the base ${BASE}: /a/`]);
});

test('hand-written pages are moved under the base', () => {
  const repo = tree({
    'website/pages/index.mdx': 'hero:\n      link: /a/\n[b](/b/) <X href="/c/" /> [d](https://example.com/)\n',
  });
  const out = path.join(repo, 'out');
  assert.deepEqual(sync(repo, out), []);
  const page = fs.readFileSync(path.join(out, 'index.mdx'), 'utf8');
  for (const to of ['/a/', '/b/', '/c/']) assert.ok(page.includes(withBase(to)), to);
  assert.ok(page.includes('](https://example.com/)'));
});
