// Maps docs/guide-docs (and SECURITY.md) into src/content/docs. Nothing is copied into git.
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { withBase } from './site.mjs';

const REPOSITORY = 'https://github.com/shamir-db/shamir-db';
const DOCS = 'docs/guide-docs/';
const SPEC = 'client-server-protocol-spec/';
const EXCLUDED = new Set([`${DOCS}CI_PERF_GATE_RUNBOOK.md`]);
const UNTRANSLATED = 'This content is not available in your language yet. It is shown in Russian.';

const ROUTES = {
  'guide/README': ['docs/learn', 'index'],
  'guide/00-quickstart': ['docs/start/quickstart'],
  'guide/rust-client': ['docs/start/rust'],
  'guide/node-client': ['docs/start/node'],
  'guide/client-matrix': ['docs/reference/clients'],
  'guide/first-release-boundaries': ['docs/reference/first-release-boundaries'],
  'guide/operator-facts': ['docs/reference/operator-facts'],
  'guide/PR1C-MIGRATION': ['docs/how-to/typed-protocol-options'],
  'runtime-orphan-repair': ['docs/how-to/runtime-orphan-repair'],
  'reference/OQL': ['docs/reference/oql'],
  'reference/DDL': ['docs/reference/ddl'],
  'reference/ERRORS': ['docs/reference/errors'],
  'LIMITS_REFERENCE': ['docs/reference/limits'],
  'COMPATIBILITY_POLICY': ['docs/reference/compatibility'],
  'KNOWN_LIMITATIONS': ['limitations'],
  'security/data-protection': ['docs/explain/data-protection'],
  'architecture/SEED_FORMAT': ['docs/explain/seed-format'],
  'follower-journal-durability': ['docs/explain/follower-journal-durability'],
};

const kebab = (name) => name.toLowerCase().replaceAll('_', '-');

/** Site route of a repository Markdown file. */
export function route(file) {
  if (file === 'SECURITY.md') return { slug: 'security', locale: '', index: false };
  let name = file.slice(DOCS.length, -'.md'.length);
  const locale = name.startsWith('guide/ru/') ? 'ru' : '';
  if (locale) name = name.replace('guide/ru/', 'guide/');
  let [slug, index] = ROUTES[name] ?? [];
  if (!slug) {
    if (name.startsWith('guide/')) slug = `docs/learn/${kebab(name.slice('guide/'.length))}`;
    else if (name.startsWith(SPEC)) slug = `docs/reference/protocol/${kebab(name.slice(SPEC.length))}`;
    else slug = `docs/${kebab(name)}`;
    if (slug.endsWith('/readme')) [slug, index] = [slug.slice(0, -'/readme'.length), 'index'];
  }
  return { slug, locale, index: index === 'index' };
}

/** Lines of a page with a flag for the ones inside (or delimiting) a code fence. */
function lines(text) {
  let fence = null;
  return text.split(/\r?\n/).map((line) => {
    const mark = /^\s*(?:>\s*)*(`{3,}|~{3,})(.*)$/.exec(line);
    if (fence) {
      if (mark && mark[1].startsWith(fence) && !mark[2].trim()) fence = null;
      return { line, code: true };
    }
    // Backticks after the opening run make it an inline span, not a fence.
    const opens = Boolean(mark) && !(mark[1][0] === '`' && mark[2].includes('`'));
    if (opens) fence = mark[1];
    return { line, code: opens };
  });
}

const CODE_SPAN = /(`+)([\s\S]*?[^`])\1(?!`)/g;

/** Same length, with the content of inline code blanked. */
const mask = (line) => line.replace(CODE_SPAN, (span, ticks, body) => ticks + 'x'.repeat(body.length) + ticks);

function plainTitle(heading) {
  return heading
    .replace(/\[([^\]]*)\]\([^)]*\)/g, '$1')
    .split(/(`[^`]*`)/)
    .map((part) => (part.startsWith('`') ? part.slice(1, -1) : part.replace(/<[^>]+>|\*\*/g, '')))
    .join('');
}

const slugOf = (title) => title.toLowerCase().replace(/[^\p{L}\p{M}\p{N}\p{Pc}\- ]/gu, '').replaceAll(' ', '-');

function headings(text) {
  return lines(text)
    .filter((l) => !l.code)
    .flatMap(({ line }) => {
      const found = /^(#{1,6}) +(.+?)(?: +#+)? *$/.exec(line);
      return found ? [{ depth: found[1].length, title: plainTitle(found[2]) }] : [];
    });
}

function anchorsOf(text) {
  const seen = new Map();
  const anchors = new Set();
  for (const { title } of headings(text)) {
    const slug = slugOf(title);
    const count = seen.get(slug) ?? 0;
    seen.set(slug, count + 1);
    anchors.add(count ? `${slug}-${count}` : slug);
  }
  for (const [, id] of text.matchAll(/<a (?:id|name)="([^"]+)"/g)) anchors.add(id);
  return anchors;
}

function isRussian(text) {
  const prose = lines(text).filter((l) => !l.code).map((l) => l.line.replace(CODE_SPAN, ' ')).join('\n');
  const cyrillic = prose.match(/[а-яё]/gi)?.length ?? 0;
  const latin = prose.match(/[a-z]/gi)?.length ?? 0;
  // Russian prose full of code terms still has one Cyrillic letter to four Latin ones.
  return cyrillic > latin / 4;
}

function walk(root, dir) {
  if (!fs.existsSync(path.join(root, dir))) return [];
  return fs.readdirSync(path.join(root, dir), { withFileTypes: true }).flatMap((entry) => {
    const child = `${dir}${entry.name}`;
    return entry.isDirectory() ? walk(root, `${child}/`) : [child];
  });
}

/** Writes the site content under `out`; returns the list of problems. */
export function sync(repo, out) {
  const errors = [];
  const read = (file) => fs.readFileSync(path.join(repo, file), 'utf8');
  const files = walk(repo, DOCS).filter((f) => f.endsWith('.md') && !EXCLUDED.has(f));
  if (fs.existsSync(path.join(repo, 'SECURITY.md'))) files.push('SECURITY.md');
  const pages = new Map(files.map((file) => [file, route(file)]));
  const translated = new Set([...pages.values()].filter((p) => p.locale === 'ru').map((p) => p.slug));

  function resolve(source, locale, target) {
    if (/^[a-z][a-z0-9+.-]*:|^\/\//i.test(target)) return target;
    const hash = target.indexOf('#');
    const name = decodeURIComponent(hash < 0 ? target : target.slice(0, hash));
    let anchor = hash < 0 ? '' : decodeURIComponent(target.slice(hash + 1));
    let file = name ? path.posix.join(path.posix.dirname(source), name).replace(/\/$/, '') : source;
    if (file.startsWith('..') || !fs.existsSync(path.join(repo, file))) throw new Error(`no such file: ${target}`);
    const isDirectory = fs.statSync(path.join(repo, file)).isDirectory();
    if (isDirectory && pages.has(`${file}/README.md`)) file = `${file}/README.md`;
    if (anchor && file.endsWith('.md') && !anchorsOf(read(file)).has(anchor)) {
      throw new Error(`no such heading: ${target}`);
    }
    const page = pages.get(file);
    if (!page) {
      if (/\.(png|jpe?g|gif|svg|webp)$/i.test(file)) throw new Error(`images are not mapped: ${target}`);
      const kind = isDirectory ? 'tree' : 'blob';
      return `${REPOSITORY}/${kind}/master/${encodeURI(file)}${anchor ? `#${anchor}` : ''}`;
    }
    // The page title is not a heading of the built page.
    const title = headings(read(file)).find((h) => h.depth === 1);
    if (title && anchor === slugOf(title.title)) anchor = '';
    let to = page.locale;
    if (!to && locale === 'ru') {
      // An anchor names a heading of this very file, not of its translation.
      const own = pages.get(source).slug === page.slug;
      if (!own && !(anchor && translated.has(page.slug))) to = 'ru';
    }
    return withBase(`/${to ? `${to}/` : ''}${page.slug}/${anchor ? `#${anchor}` : ''}`);
  }

  function render(source, locale, banner) {
    const page = pages.get(source);
    let title = null;
    const body = [];
    for (const [number, { line, code }] of lines(read(source)).entries()) {
      if (code) {
        body.push(line);
        continue;
      }
      const heading = title === null && /^# +(.+?) *$/.exec(line);
      if (heading) {
        title = plainTitle(heading[1]);
        continue;
      }
      let result = '';
      let done = 0;
      for (const link of mask(line).matchAll(/\]\(\s*<?([^)\s>]+)>?((?:\s+"[^"]*")?\s*)\)/g)) {
        const [whole, masked] = link;
        const start = link.index + whole.indexOf(masked, 2);
        const target = line.slice(start, start + masked.length);
        try {
          result += line.slice(done, start) + resolve(source, locale, target);
        } catch (error) {
          errors.push(`${source}:${number + 1}: ${error.message}`);
          result += line.slice(done, start) + target;
        }
        done = start + target.length;
      }
      body.push(result + line.slice(done));
    }
    if (title === null) errors.push(`${source}: no level-one heading`);
    const floor = /\/(\d\d)-/.exec(source);
    const order = page.index ? 0 : floor ? Number(floor[1]) + 1 : null;
    const front = [`title: ${JSON.stringify(title ?? source)}`];
    if (order !== null) front.push('sidebar:', `  order: ${order}`);
    if (banner) front.push('banner:', `  content: ${JSON.stringify(UNTRANSLATED)}`);
    return `---\n${front.join('\n')}\n---\n\n${body.join('\n')}`;
  }

  function write(file, text) {
    fs.mkdirSync(path.dirname(path.join(out, file)), { recursive: true });
    fs.writeFileSync(path.join(out, file), text);
  }

  fs.rmSync(out, { recursive: true, force: true });
  const written = new Map();
  function emit(source, locale, banner) {
    const { slug, index } = pages.get(source);
    const file = `${locale ? `${locale}/` : ''}${slug}${index ? '/index' : ''}.md`;
    if (written.has(file)) errors.push(`${source}: same page as ${written.get(file)}`);
    written.set(file, source);
    write(file, render(source, locale, banner));
  }

  for (const [source, page] of pages) {
    if (page.locale) {
      emit(source, page.locale, false);
      continue;
    }
    // A page that exists in Russian only: flagged in the English tree, plain under /ru/.
    const russian = isRussian(read(source));
    emit(source, '', russian);
    if (russian && !translated.has(page.slug)) emit(source, 'ru', false);
  }

  // Hand-written pages link from the site root: Markdown links, `href` and hero `link`.
  for (const file of walk(repo, 'website/pages/')) {
    const text = read(file).replace(/(\]\(|href="|^\s*link: )(\/(?!\/)[^)"\s]*)/gm, (_, head, to) => head + withBase(to));
    write(file.slice('website/pages/'.length), text);
  }
  return errors;
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const website = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
  const errors = sync(path.resolve(website, '..'), path.join(website, 'src', 'content', 'docs'));
  for (const error of errors) console.error(error);
  if (errors.length) process.exit(1);
}
