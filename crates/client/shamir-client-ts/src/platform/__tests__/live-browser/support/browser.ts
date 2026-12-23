/** A headless Chrome or Edge of the machine, started by the test and driven over DevTools. */

import { spawn, type ChildProcess } from 'node:child_process';
import { createHash, X509Certificate } from 'node:crypto';
import * as fs from 'node:fs';
import * as os from 'node:os';
import * as path from 'node:path';

import { BrowserPage } from './browser-page.js';
import { CdpConnection } from './cdp.js';

const START_TIMEOUT_MS = 30_000;
const EXIT_TIMEOUT_MS = 10_000;

function candidates(env: NodeJS.ProcessEnv): string[] {
  if (process.platform === 'win32') {
    const roots = [env['PROGRAMFILES'], env['PROGRAMFILES(X86)'], env['LOCALAPPDATA']].filter(
      (root): root is string => root !== undefined,
    );
    const installed = [
      ['Google', 'Chrome', 'Application', 'chrome.exe'],
      ['Microsoft', 'Edge', 'Application', 'msedge.exe'],
    ];
    return installed.flatMap((parts) => roots.map((root) => path.join(root, ...parts)));
  }
  if (process.platform === 'darwin') {
    return ['/Applications/Google Chrome.app/Contents/MacOS/Google Chrome'];
  }
  const dirs = (env['PATH'] ?? '').split(path.delimiter);
  return ['google-chrome', 'google-chrome-stable', 'chromium', 'chromium-browser'].flatMap((name) =>
    dirs.map((dir) => path.join(dir, name)),
  );
}

/** `SHAMIR_BROWSER_BIN` or `CHROME_BIN`, else an installed Chrome or Edge. */
export function findBrowser(env: NodeJS.ProcessEnv = process.env): string | undefined {
  return env['SHAMIR_BROWSER_BIN'] || env['CHROME_BIN'] || candidates(env).find((bin) => fs.existsSync(bin));
}

/** The form `--ignore-certificate-errors-spki-list` takes. */
export function spkiSha256(certificatePem: string): string {
  const spki = new X509Certificate(certificatePem).publicKey.export({ type: 'spki', format: 'der' });
  return createHash('sha256').update(spki).digest('base64');
}

export class Browser {
  private constructor(
    private readonly child: ChildProcess,
    private readonly cdp: CdpConnection,
    private readonly profile: string,
  ) {}

  /**
   * Start `bin` with a fresh profile. Certificate errors are ignored for the
   * keys of `trustedSpki` only; every other check of the browser stays.
   */
  static async launch(bin: string, trustedSpki: string[]): Promise<Browser> {
    const profile = fs.mkdtempSync(path.join(os.tmpdir(), 'shamir-ts-browser-'));
    const child = spawn(
      bin,
      [
        '--headless=new',
        '--remote-debugging-port=0',
        `--user-data-dir=${profile}`,
        `--ignore-certificate-errors-spki-list=${trustedSpki.join(',')}`,
        '--no-first-run',
        '--no-default-browser-check',
        '--disable-background-networking',
        '--disable-gpu',
        // The CI runners give no user namespace; the only pages are the test's own.
        ...(process.platform === 'linux' ? ['--no-sandbox', '--disable-dev-shm-usage'] : []),
        'about:blank',
      ],
      { stdio: ['ignore', 'ignore', 'pipe'] },
    );
    try {
      const url = await new Promise<string>((resolve, reject) => {
        let output = '';
        const timer = setTimeout(
          () => reject(new Error(`no DevTools endpoint from ${bin}:\n${output}`)),
          START_TIMEOUT_MS,
        );
        const fail = (why: string): void => {
          clearTimeout(timer);
          reject(new Error(`${bin} ${why}:\n${output}`));
        };
        child.on('error', (error) => fail(error.message));
        child.on('exit', (code) => fail(`exited with ${code}`));
        child.stderr?.on('data', (chunk: Buffer) => {
          output += chunk.toString();
          const found = /DevTools listening on (ws:\/\/\S+)/.exec(output);
          if (found === null) return;
          clearTimeout(timer);
          resolve(found[1]!);
        });
      });
      return new Browser(child, await CdpConnection.open(url), profile);
    } catch (error) {
      child.kill('SIGKILL');
      throw error;
    }
  }

  openPage(url: string, log: (line: string) => void): Promise<BrowserPage> {
    return BrowserPage.open(this.cdp, url, log);
  }

  async close(): Promise<void> {
    const exited =
      this.child.exitCode === null
        ? new Promise<void>((resolve) => this.child.once('exit', () => resolve()))
        : Promise.resolve();
    // The reply may not arrive: the browser is closing.
    void this.cdp.send('Browser.close').catch(() => undefined);
    const forced = setTimeout(() => this.child.kill('SIGKILL'), EXIT_TIMEOUT_MS);
    await exited;
    clearTimeout(forced);
    this.cdp.close();
    try {
      fs.rmSync(this.profile, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
    } catch {
      // A helper process may still hold a file of the temporary profile.
    }
  }
}
