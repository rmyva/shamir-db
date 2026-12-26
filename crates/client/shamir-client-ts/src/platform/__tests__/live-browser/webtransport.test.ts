/**
 * The browser entry in a real headless browser, over WebTransport (QUIC)
 * against a real server. The server's certificate is trusted by its hash only.
 * Run by `npm run test:browser`.
 *
 * Skipped without a release server binary or a Chrome/Edge.
 */

import { afterAll, beforeAll, describe, expect, it, vi } from 'vitest';
import { X509Certificate, createHash } from 'node:crypto';
import * as fs from 'node:fs';
import * as os from 'node:os';
import * as path from 'node:path';

import type { ShamirClient } from '../../../index.js';
import {
  ADMIN_PASSWORD,
  ADMIN_USER,
  HOST,
  SERVER_AVAILABLE,
  connectNativeAs,
  generateSelfSignedCert,
  setupDb,
  startMultiListenerServer,
  type MultiServerHandle,
} from '../../../__tests__/e2e-harness.js';
import {
  FailureRecorder,
  withFailureDiagnostics,
} from '../../../__tests__/connection/support/failure-diagnostics.js';
import { Browser, findBrowser, spkiSha256 } from './support/browser.js';
import type { BrowserPage } from './support/browser-page.js';
import { bundlePage } from './support/bundle.js';
import { buildClient, PageServer } from './support/page-server.js';

const BROWSER = findBrowser();
/** The page server's two origins: the server allows the first only. */
const ALLOWED = 0;
const REFUSED = 1;

describe.skipIf(!SERVER_AVAILABLE || BROWSER === undefined)('browser client over WebTransport', () => {
  const recorder = new FailureRecorder();
  let workDir = '';
  let pages: PageServer | undefined;
  let server: MultiServerHandle | undefined;
  let admin: ShamirClient | undefined;
  let browser: Browser | undefined;
  let page: BrowserPage | undefined;
  let db = '';
  let pin: number[] = [];
  let certificateHash: number[] = [];

  const diagnosed = <T>(step: string, body: () => Promise<T>): Promise<T> => {
    recorder.mark(step);
    return withFailureDiagnostics(recorder, () => server?.logs() ?? '', body);
  };
  const open = (origin: number): Promise<BrowserPage> =>
    browser!.openPage(`https://${pages!.authority(origin)}/`, (line) => recorder.event(line));
  const login = () => ({
    port: server!.webTransportPort!,
    username: ADMIN_USER,
    password: ADMIN_PASSWORD,
    pin,
    certificateHash,
  });

  beforeAll(() =>
    diagnosed('start', async () => {
      workDir = fs.mkdtempSync(path.join(os.tmpdir(), 'shamir-ts-webtransport-'));
      buildClient(path.join(workDir, 'client'));
      await bundlePage(path.join(workDir, 'bundle'));
      expect(generateSelfSignedCert(workDir)).toBe(true);
      const tls = {
        key: fs.readFileSync(path.join(workDir, 'key.pem'), 'utf8'),
        cert: fs.readFileSync(path.join(workDir, 'cert.pem'), 'utf8'),
      };
      pages = await PageServer.start(tls, path.join(workDir, 'client'), path.join(workDir, 'bundle'), 2);
      server = await startMultiListenerServer({
        origin: `https://${pages.authority(ALLOWED)}`,
        webTransport: true,
        // The reason of a refused session is logged at debug.
        logLevel: 'debug',
      });
      const der = new X509Certificate(server.caPem).raw;
      certificateHash = Array.from(createHash('sha256').update(der).digest());
      admin = await connectNativeAs('tcp', HOST, server.tcpPort, server.caPem, ADMIN_USER, ADMIN_PASSWORD);
      pin = Array.from(admin.trustedPin());
      db = await setupDb(admin, 'webtransport', ['people']);
      // The pages' certificate only: the server's is taken by its hash.
      browser = await Browser.launch(BROWSER!, [spkiSha256(tls.cert)]);
      page = await open(ALLOWED);
    }), 120_000);

  afterAll(async () => {
    await browser?.close();
    await admin?.close().catch(() => undefined);
    await server?.stop();
    await pages?.stop();
    if (workDir !== '') fs.rmSync(workDir, { recursive: true, force: true });
  }, 60_000);

  it('logs in with a password, the pinned server key and the page origin', () =>
    diagnosed('password login', async () => {
      const signedIn = await page!.run('signInWebTransport', login());
      expect(signedIn).toEqual({ origin: `https://${pages!.authority(ALLOWED)}`, sessionIdLength: 32, pin });
    }));

  it('refuses a server that is not the pinned one', () =>
    diagnosed('wrong pin', async () => {
      const other = await open(ALLOWED);
      const wrong = pin.map((byte, i) => (i === 0 ? byte ^ 1 : byte));
      try {
        const outcome = await other.step('signInWebTransport', { ...login(), pin: wrong });
        expect(outcome).toMatchObject({
          ok: false,
          error: { name: 'ServerIdentityChangedError', reason: 'pin_mismatch' },
        });
      } finally {
        await other.close();
      }
    }));

  it('writes and reads a reply of many packets', () =>
    diagnosed('query', async () => {
      const rows = Array.from({ length: 200 }, (_, i) => ({
        id: `p${i}`,
        name: 'n'.repeat(1024),
        city: 'Haifa',
      }));
      await page!.run('insert', { db, rows });
      expect(await page!.run<object[]>('find', { db, city: 'Haifa' })).toHaveLength(rows.length);
    }));

  it('resumes the session on a new connection', () =>
    diagnosed('reconnect', async () => {
      const { before, after } = await page!.run<{ before: string; after: string }>('resumeWebTransport', {
        port: server!.webTransportPort!,
        certificateHash,
      });
      expect(BigInt(after)).toBe(BigInt(before) + 1n);
      const stale = await page!.run<{ refused: string; requiresPrimaryLogin: boolean }>(
        'staleResumeWebTransport',
        { port: server!.webTransportPort!, certificateHash },
      );
      expect(stale).toEqual({ refused: 'ReconnectRequiredError', requiresPrimaryLogin: true });
      expect(await page!.run('logout')).toBe(1);
    }));

  it('is refused from a page origin the server does not allow', () =>
    diagnosed('refused origin', async () => {
      const foreign = await open(REFUSED);
      const outcome = await foreign.step('signInWebTransport', login());
      expect(outcome).toMatchObject({
        ok: false,
        error: { message: expect.stringContaining('WebTransport failed to connect') },
      });
      // The server's log line is read from its pipe, after the refusal.
      await vi.waitFor(
        () => expect(server!.logs()).toContain(`NotAllowed("https://${pages!.authority(REFUSED)}")`),
        { timeout: 10_000 },
      );
      await foreign.close();
    }));
});
