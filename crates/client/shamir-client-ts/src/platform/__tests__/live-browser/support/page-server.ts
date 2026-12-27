/**
 * The HTTPS server of the tested application: the page without a bundler (`/`)
 * and with one (`/bundled`), the built client, its dependencies and, on the
 * same origin, the server's REST listener.
 */

import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import * as fs from 'node:fs';
import * as http from 'node:http';
import * as https from 'node:https';
import * as net from 'node:net';
import * as path from 'node:path';
import { fileURLToPath } from 'node:url';

const PACKAGE_DIR = fileURLToPath(new URL('../../../../../', import.meta.url));
const PAGE_DIR = fileURLToPath(new URL('../page/', import.meta.url));

/** What a page without a bundler needs to resolve the client's imports. */
const IMPORT_MAP = JSON.stringify({
  imports: {
    '@shamir/client/browser': '/client/browser.js',
    '@msgpack/msgpack': '/vendor/@msgpack/msgpack/dist.esm/index.mjs',
    '@noble/ciphers/utils': '/vendor/@noble/ciphers/esm/utils.js',
    '@noble/ed25519': '/vendor/@noble/ed25519/index.js',
    '@noble/hashes/crypto': '/vendor/@noble/hashes/esm/crypto.js',
    '@noble/hashes/hmac': '/vendor/@noble/hashes/esm/hmac.js',
    '@noble/hashes/sha256': '/vendor/@noble/hashes/esm/sha256.js',
    '@noble/hashes/sha512': '/vendor/@noble/hashes/esm/sha512.js',
    'argon2-browser': '/page/argon2-shim.js',
  },
});

const HTML = `<!doctype html>
<meta charset="utf-8">
<title>shamir client</title>
<script type="importmap">${IMPORT_MAP}</script>
<script src="/vendor/argon2-browser/dist/argon2-bundled.min.js"></script>
<script type="module" src="/page/scenarios.js"></script>
`;

const BUNDLED_HTML = `<!doctype html>
<meta charset="utf-8">
<title>shamir client, bundled</title>
<script type="module" src="/bundled/bundle.js"></script>
`;

/** WebAssembly (Argon2id) needs `'wasm-unsafe-eval'`; the database is on another port. */
const CSP = [
  "default-src 'self'",
  `script-src 'self' 'wasm-unsafe-eval' 'sha256-${createHash('sha256').update(IMPORT_MAP).digest('base64')}'`,
  // `https:` is WebTransport.
  "connect-src 'self' wss://127.0.0.1:* https://127.0.0.1:*",
].join('; ');

/** Compile the package as published into `outDir`. */
export function buildClient(outDir: string): void {
  const tsc = path.join(PACKAGE_DIR, 'node_modules', 'typescript', 'bin', 'tsc');
  execFileSync(process.execPath, [tsc, '-p', 'configs/tsconfig.build.json', '--outDir', outDir], {
    cwd: PACKAGE_DIR,
    // tsc reports its errors on stdout.
    stdio: 'inherit',
  });
}

export class PageServer {
  private rest: { port: number; ca: string } | undefined;
  private readonly servers: https.Server[] = [];

  private constructor(
    private readonly clientDir: string,
    private readonly bundleDir: string,
  ) {}

  /** `origins` servers of the same content, each an origin of its own. */
  static async start(
    tls: { key: string; cert: string },
    clientDir: string,
    bundleDir: string,
    origins: number,
  ): Promise<PageServer> {
    const pages = new PageServer(clientDir, bundleDir);
    for (let i = 0; i < origins; i += 1) {
      const server = https.createServer(tls, (req, res) => pages.answer(req, res));
      await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve));
      pages.servers.push(server);
    }
    return pages;
  }

  /** `127.0.0.1:port` of the `index`th origin. */
  authority(index: number): string {
    return `127.0.0.1:${(this.servers[index]!.address() as net.AddressInfo).port}`;
  }

  /** Where `/shamir/v1/` goes; `ca` verifies it. */
  forwardRestTo(port: number, ca: string): void {
    this.rest = { port, ca };
  }

  async stop(): Promise<void> {
    await Promise.all(
      this.servers.map((server) => {
        server.closeAllConnections();
        return new Promise<void>((resolve) => server.close(() => resolve()));
      }),
    );
  }

  private answer(req: http.IncomingMessage, res: http.ServerResponse): void {
    const url = req.url ?? '/';
    if (url === '/' || url === '/bundled') {
      res.writeHead(200, { 'content-type': 'text/html', 'content-security-policy': CSP });
      res.end(url === '/' ? HTML : BUNDLED_HTML);
    } else if (url.startsWith('/shamir/v1/')) {
      this.forward(req, res);
    } else {
      this.file(url, res);
    }
  }

  private file(url: string, res: http.ServerResponse): void {
    const roots = [
      ['/client/', this.clientDir],
      ['/bundled/', this.bundleDir],
      ['/page/', PAGE_DIR],
      ['/vendor/', path.join(PACKAGE_DIR, 'node_modules')],
    ] as const;
    for (const [prefix, root] of roots) {
      if (!url.startsWith(prefix)) continue;
      const file = path.join(root, url.slice(prefix.length));
      if (path.relative(root, file).startsWith('..') || !fs.existsSync(file)) break;
      res.writeHead(200, { 'content-type': 'text/javascript' });
      res.end(fs.readFileSync(file));
      return;
    }
    res.writeHead(404);
    res.end();
  }

  private forward(req: http.IncomingMessage, res: http.ServerResponse): void {
    const chunks: Buffer[] = [];
    req.on('data', (chunk: Buffer) => chunks.push(chunk));
    req.on('end', () => {
      const rest = this.rest!;
      const body = Buffer.concat(chunks);
      const headers: http.OutgoingHttpHeaders = { ...req.headers };
      delete headers['connection'];
      if (body.length > 0) headers['content-length'] = body.length;
      const upstream = https.request(
        { host: '127.0.0.1', port: rest.port, ca: rest.ca, agent: false, method: req.method, path: req.url, headers },
        (reply) => {
          res.writeHead(reply.statusCode ?? 502, reply.headers);
          reply.pipe(res);
        },
      );
      upstream.on('error', () => {
        res.writeHead(502);
        res.end();
      });
      upstream.end(body);
    });
  }
}
