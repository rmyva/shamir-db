/** One tab of the headless browser, driving the steps of `page/scenarios.js`. */

import type { CdpConnection, CdpEvent } from './cdp.js';

const LOAD_TIMEOUT_MS = 30_000;
const STEP_TIMEOUT_MS = 30_000;

export type StepOutcome<T> =
  | { ok: true; value: T }
  | { ok: false; error: { name?: string; message?: string; reason?: string; code?: string } };

interface Evaluated {
  result: { value?: unknown };
  exceptionDetails?: { text: string; exception?: { description?: string } };
}

async function within<T>(work: Promise<T>, ms: number, what: string): Promise<T> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  const late = new Promise<never>((_resolve, reject) => {
    timer = setTimeout(() => reject(new Error(`${what} did not finish within ${ms} ms`)), ms);
  });
  try {
    return await Promise.race([work, late]);
  } finally {
    clearTimeout(timer);
  }
}

export class BrowserPage {
  private constructor(
    private readonly cdp: CdpConnection,
    private readonly targetId: string,
    private readonly sessionId: string,
    private readonly unsubscribe: () => void,
  ) {}

  /** Open `url` in a new tab; `log` receives its console, exceptions and browser errors. */
  static async open(cdp: CdpConnection, url: string, log: (line: string) => void): Promise<BrowserPage> {
    const { targetId } = await cdp.send<{ targetId: string }>('Target.createTarget', { url: 'about:blank' });
    const { sessionId } = await cdp.send<{ sessionId: string }>('Target.attachToTarget', {
      targetId,
      flatten: true,
    });
    let loaded = (): void => {};
    const load = new Promise<void>((resolve) => {
      loaded = resolve;
    });
    const unsubscribe = cdp.subscribe((event: CdpEvent) => {
      if (event.sessionId !== sessionId) return;
      if (event.method === 'Page.loadEventFired') loaded();
      else if (/consoleAPICalled|exceptionThrown|entryAdded/.test(event.method)) {
        log(`${event.method} ${JSON.stringify(event.params)}`);
      }
    });
    const page = new BrowserPage(cdp, targetId, sessionId, unsubscribe);
    for (const domain of ['Runtime', 'Log', 'Page']) await cdp.send(`${domain}.enable`, {}, sessionId);
    const { errorText } = await cdp.send<{ errorText?: string }>('Page.navigate', { url }, sessionId);
    if (errorText !== undefined) throw new Error(`cannot open ${url}: ${errorText}`);
    await within(load, LOAD_TIMEOUT_MS, `loading ${url}`);
    if ((await page.evaluate('typeof window.live')) !== 'object') {
      throw new Error(`the scenarios of ${url} did not load; see the browser events`);
    }
    return page;
  }

  /** Run one step of the page. */
  async step<T = unknown>(name: string, args: object = {}): Promise<StepOutcome<T>> {
    const call = `window.live.run(${JSON.stringify(name)}, ${JSON.stringify(args)})`;
    return JSON.parse((await this.evaluate(call)) as string) as StepOutcome<T>;
  }

  /** Run one step that must succeed. */
  async run<T = unknown>(name: string, args: object = {}): Promise<T> {
    const outcome = await this.step<T>(name, args);
    if (!outcome.ok) throw new Error(`step ${name} failed: ${JSON.stringify(outcome.error)}`);
    return outcome.value;
  }

  async close(): Promise<void> {
    this.unsubscribe();
    await this.cdp.send('Target.closeTarget', { targetId: this.targetId });
  }

  private async evaluate(expression: string): Promise<unknown> {
    const evaluated = await within(
      this.cdp.send<Evaluated>(
        'Runtime.evaluate',
        { expression, awaitPromise: true, returnByValue: true },
        this.sessionId,
      ),
      STEP_TIMEOUT_MS,
      expression.slice(0, 80),
    );
    const thrown = evaluated.exceptionDetails;
    if (thrown !== undefined) throw new Error(thrown.exception?.description ?? thrown.text);
    return evaluated.result.value;
  }
}
