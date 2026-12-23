/**
 * The browser entry in a real headless browser, over WSS against a real
 * server. The page is served by a local HTTPS server; `page/example.js` is the
 * application code it runs. Run by `npm run test:browser`.
 *
 * Skipped without a release server binary or a Chrome/Edge.
 */

import { afterAll, beforeAll, describe, expect, it, vi } from 'vitest';
import * as fs from 'node:fs';
import * as os from 'node:os';
import * as path from 'node:path';

import { Batch, write, type ShamirClient } from '../../../index.js';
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
import { TcpRelay } from './support/tcp-relay.js';

const BROWSER = findBrowser();
const KEY_ID = 'this-device';
/** The page server's two origins: the server allows the first only. */
const ALLOWED = 0;
const REFUSED = 1;

interface SignedIn {
  origin: string;
  sessionIdLength: number;
  pin: number[];
}

describe.skipIf(!SERVER_AVAILABLE || BROWSER === undefined)('browser client in a real browser', () => {
  const recorder = new FailureRecorder();
  let workDir = '';
  let pages: PageServer | undefined;
  let relay: TcpRelay | undefined;
  let server: MultiServerHandle | undefined;
  let admin: ShamirClient | undefined;
  let browser: Browser | undefined;
  let page: BrowserPage | undefined;
  let db = '';
  let pin: number[] = [];

  const diagnosed = <T>(step: string, body: () => Promise<T>): Promise<T> => {
    recorder.mark(step);
    return withFailureDiagnostics(recorder, () => server?.logs() ?? '', body);
  };
  const open = (origin: number, page = ''): Promise<BrowserPage> =>
    browser!.openPage(`https://${pages!.authority(origin)}/${page}`, (line) => recorder.event(line));
  const login = () => ({ port: relay!.port, username: ADMIN_USER, password: ADMIN_PASSWORD, pin });
  const addPerson = (id: string, name: string, city: string) =>
    admin!.execute(db, Batch.create(id).add('row', write.insert('people', [{ id, name, city }])).build());

  beforeAll(() =>
    diagnosed('start', async () => {
      workDir = fs.mkdtempSync(path.join(os.tmpdir(), 'shamir-ts-pages-'));
      buildClient(path.join(workDir, 'client'));
      await bundlePage(path.join(workDir, 'bundle'));
      expect(generateSelfSignedCert(workDir)).toBe(true);
      const tls = {
        key: fs.readFileSync(path.join(workDir, 'key.pem'), 'utf8'),
        cert: fs.readFileSync(path.join(workDir, 'cert.pem'), 'utf8'),
      };
      pages = await PageServer.start(tls, path.join(workDir, 'client'), path.join(workDir, 'bundle'), 2);
      relay = await TcpRelay.start();
      server = await startMultiListenerServer({
        origin: `https://${pages.authority(ALLOWED)}`,
        browserAuthority: `${HOST}:${relay.port}`,
        restAuthority: pages.authority(ALLOWED),
        // The reason of a refused upgrade is logged at debug.
        logLevel: 'debug',
      });
      relay.forwardTo(server.browserPort);
      pages.forwardRestTo(server.restPort!, server.caPem);
      admin = await connectNativeAs('tcp', HOST, server.tcpPort, server.caPem, ADMIN_USER, ADMIN_PASSWORD);
      pin = Array.from(admin.trustedPin());
      db = await setupDb(admin, 'browser', ['people']);
      browser = await Browser.launch(BROWSER!, [spkiSha256(tls.cert), spkiSha256(server.caPem)]);
      page = await open(ALLOWED);
    }), 120_000);

  afterAll(async () => {
    await browser?.close();
    await admin?.close().catch(() => undefined);
    await server?.stop();
    await relay?.stop();
    await pages?.stop();
    if (workDir !== '') fs.rmSync(workDir, { recursive: true, force: true });
  }, 60_000);

  it('logs in with a password, the pinned server key and the page origin', () =>
    diagnosed('password login', async () => {
      const signedIn = await page!.run<SignedIn>('signIn', login());
      expect(signedIn).toEqual({ origin: `https://${pages!.authority(ALLOWED)}`, sessionIdLength: 32, pin });
    }));

  it('refuses a server that is not the pinned one', () =>
    diagnosed('wrong pin', async () => {
      const other = await open(ALLOWED);
      const wrong = pin.map((byte, i) => (i === 0 ? byte ^ 1 : byte));
      const outcome = await other.step('signIn', { ...login(), pin: wrong });
      expect(outcome).toMatchObject({
        ok: false,
        error: { name: 'ServerIdentityChangedError', reason: 'pin_mismatch' },
      });
      await other.close();
    }));

  it('writes and queries by field names', () =>
    diagnosed('query', async () => {
      await addPerson('p1', 'Ada', 'Haifa');
      await page!.run('insert', { db, rows: [{ id: 'p2', name: 'Ben', city: 'Haifa' }] });
      await page!.run('insert', { db, rows: [{ id: 'p3', name: 'Cal', city: 'Safed' }] });
      const found = await page!.run<object[]>('find', { db, city: 'Haifa' });
      expect(found).toHaveLength(2);
      expect(found).toEqual(
        expect.arrayContaining([
          expect.objectContaining({ id: 'p1', name: 'Ada' }),
          expect.objectContaining({ id: 'p2', name: 'Ben' }),
        ]),
      );
    }));

  it('works in an application built by a bundler, with no setting for the client', () =>
    diagnosed('bundled page', async () => {
      const bundled = await open(ALLOWED, 'bundled');
      expect(await bundled.run<SignedIn>('signIn', login())).toMatchObject({ sessionIdLength: 32, pin });
      expect(await bundled.run<object[]>('find', { db, city: 'Safed' })).toHaveLength(1);
      expect(await bundled.run('logout')).toBe(1);
      await bundled.close();
    }));

  it('receives a subscription push named by fields', () =>
    diagnosed('subscription', async () => {
      await page!.run('watch', { db, city: 'Tiberias' });
      await addPerson('p4', 'Dan', 'Tiberias');
      const pushed = await page!.run('nextPush');
      expect(pushed).toMatchObject({ id: 'p4', name: 'Dan', city: 'Tiberias' });
    }));

  it('reconnects after its socket is cut', () =>
    diagnosed('cut and reconnect', async () => {
      const before = await page!.run<{ generation: string }>('keepState');
      expect(relay!.cut()).toBeGreaterThan(0);
      expect(await page!.step('ping')).toMatchObject({ ok: false, error: { name: 'ConnectionLostError' } });
      const after = await page!.run<{ generation: string }>('resume', { port: relay!.port });
      expect(BigInt(after.generation)).toBe(BigInt(before.generation) + 1n);
      expect(await page!.run<object[]>('find', { db, city: 'Safed' })).toHaveLength(1);
    }));

  it('uses the REST client from the page origin', () =>
    diagnosed('rest', async () => {
      const found = await page!.run<object[]>('findOverRest', { db, city: 'Safed' });
      expect(found).toEqual([expect.objectContaining({ id: 'p3', name: 'Cal' })]);
    }));

  it('enrolls a non-extractable key and a new page logs in with it', () =>
    diagnosed('key login', async () => {
      const made = await page!.run<{ publicKey: number[]; extractable: boolean; exported: string }>(
        'createKey',
        { id: KEY_ID },
      );
      expect(made).toMatchObject({ extractable: false, exported: 'InvalidAccessError' });

      const publicKey = Uint8Array.from(made.publicKey);
      const challenge = await admin!.beginAuthKeyEnrollment(publicKey, 'browser');
      const message = Array.from(admin!.authKeyEnrollmentTranscript(publicKey, challenge));
      const signature = await page!.run<number[]>('signWithKey', { id: KEY_ID, message });
      const added = await admin!.addAuthKey(challenge.challenge_id, publicKey, Uint8Array.from(signature));

      await page!.close();
      page = await open(ALLOWED);
      const signedIn = await page.run('signInWithKey', {
        port: relay!.port,
        username: ADMIN_USER,
        kid: added.key.kid,
        keyId: KEY_ID,
        pin,
      });
      expect(signedIn).toEqual({ fresh: true, sessionIdLength: 32 });
      expect(await page.run<object[]>('find', { db, city: 'Haifa' })).toHaveLength(2);
    }), 60_000);

  it('logs out, and the stored key can be deleted', () =>
    diagnosed('logout', async () => {
      expect(await page!.run('logout')).toBe(1);
      expect(await page!.step('ping')).toMatchObject({ ok: false, error: { name: 'LoggedOutError' } });
      expect(await page!.run('forgetKey', { id: KEY_ID })).toEqual({ deleted: true, after: 'not_found' });
    }));

  it('is refused from a page origin the server does not allow', () =>
    diagnosed('refused origin', async () => {
      const foreign = await open(REFUSED);
      const outcome = await foreign.step('signIn', login());
      expect(outcome).toMatchObject({
        ok: false,
        error: { message: expect.stringContaining('WebSocket failed to connect') },
      });
      // The server's log line is read from its pipe, after the refusal.
      await vi.waitFor(
        () => expect(server!.logs()).toContain(`NotAllowed("https://${pages!.authority(REFUSED)}")`),
        { timeout: 10_000 },
      );
      await foreign.close();
    }));
});
