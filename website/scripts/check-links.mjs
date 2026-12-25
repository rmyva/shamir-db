// Internal links, anchors and third-party assets of the built site.
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { BASE } from './site.mjs';

const TAG = /<([a-zA-Z][^\s/>]*)((?:\s+[^\s"'=<>/]+(?:\s*=\s*(?:"[^"]*"|'[^']*'|[^\s"'=<>`]+))?|\s*\/)*)\s*>/g;
const ATTRIBUTE = /([^\s"'=<>/]+)(?:\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'=<>`]+)))?/g;
const LOADED_RELS = /\b(stylesheet|preload|modulepreload|preconnect|dns-prefetch|icon)\b/;
const EXTERNAL = /^(?:https?:)?\/\//i;

const decode = (text) =>
  text.replaceAll('&quot;', '"').replaceAll('&#x27;', "'").replaceAll('&#39;', "'").replaceAll('&#38;', '&').replaceAll('&amp;', '&');

function tags(html) {
  const bare = html.replace(/<!--[\s\S]*?-->/g, '').replace(/(<(script|style)\b[^>]*>)[\s\S]*?(<\/\2>)/gi, '$1$3');
  return [...bare.matchAll(TAG)].map(([, name, rest]) => ({
    name: name.toLowerCase(),
    attributes: new Map([...rest.matchAll(ATTRIBUTE)].map(([, key, a, b, c]) => [key.toLowerCase(), decode(a ?? b ?? c ?? '')])),
  }));
}

function files(dir) {
  return fs.readdirSync(dir, { withFileTypes: true }).flatMap((entry) => {
    const child = path.join(dir, entry.name);
    return entry.isDirectory() ? files(child) : [child];
  });
}

export function checkLinks(dist) {
  const errors = [];
  const parsed = new Map();
  const pageTags = (file) => {
    if (!parsed.has(file)) parsed.set(file, tags(fs.readFileSync(file, 'utf8')));
    return parsed.get(file);
  };
  const ids = (file) => new Set(pageTags(file).flatMap((t) => [t.attributes.get('id'), t.name === 'a' && t.attributes.get('name')]));
  const all = files(dist);
  // The 404 page offers language links to pages that are never built.
  const pages = all.filter((f) => f.endsWith('.html') && path.relative(dist, f) !== '404.html');
  if (!pages.length) errors.push('no page was built');

  for (const page of pages) {
    const where = path.relative(dist, page).replaceAll(path.sep, '/');
    for (const { name, attributes } of pageTags(page)) {
      for (const key of ['href', 'src']) {
        const value = attributes.get(key);
        if (value === undefined) continue;
        if (EXTERNAL.test(value)) {
          const loaded = key === 'src' || (name === 'link' && LOADED_RELS.test(attributes.get('rel') ?? ''));
          if (loaded) errors.push(`${where}: loads from another host: ${value}`);
          continue;
        }
        if (/^[a-z][a-z0-9+.-]*:/i.test(value)) continue;
        const url = new URL(value, `http://site${BASE}${where}`);
        if (!url.pathname.startsWith(BASE)) {
          errors.push(`${where}: outside the base ${BASE}: ${value}`);
          continue;
        }
        let target = path.join(dist, decodeURIComponent(url.pathname.slice(BASE.length)));
        if (fs.existsSync(target) && fs.statSync(target).isDirectory()) target = path.join(target, 'index.html');
        if (!fs.existsSync(target)) {
          errors.push(`${where}: no such page: ${value}`);
          continue;
        }
        const anchor = decodeURIComponent(url.hash.slice(1));
        if (anchor && target.endsWith('.html') && !ids(target).has(anchor)) errors.push(`${where}: no such anchor: ${value}`);
      }
    }
  }
  for (const sheet of all.filter((f) => f.endsWith('.css'))) {
    if (/(?:url\(|@import)\s*["']?(?:https?:)?\/\//i.test(fs.readFileSync(sheet, 'utf8'))) {
      errors.push(`${path.relative(dist, sheet)}: loads from another host`);
    }
  }
  return errors;
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const errors = checkLinks(path.resolve(process.argv[2] ?? 'dist'));
  for (const error of errors) console.error(error);
  console.log(`internal links: ${errors.length} problem(s)`);
  if (errors.length) process.exit(1);
}
