import { describe, expect, it, vi, afterEach } from 'vitest';
import { connect as connectNode } from '../../../index.js';
import { connect as connectBrowser } from '../../../browser.js';
import { ShamirClient } from '../../../core/client/client.js';
import { NodeSessionPlatform } from '../../../platform/session/native-platform.js';
import { BrowserPlatform } from '../../../platform/browser.js';
import type { ConnectOptions } from '../../../core/types/connection.js';

afterEach(() => { vi.restoreAllMocks(); });

describe('public connect contract', () => {
  it('rejects invalid connection options and preserves the SCRAM session path', async () => {
    const client = Object.create(ShamirClient.prototype) as ShamirClient;
    const connectSpy = vi.spyOn(ShamirClient, 'connect').mockResolvedValue(client);
    const options: ConnectOptions = { host: 'localhost', port: 7000, username: 'alice', password: 'safe' };
    const nodeResult: Promise<ShamirClient> = connectNode(options);
    const browserResult: Promise<ShamirClient> = connectBrowser(options);
    await expect(nodeResult).resolves.toBe(client);
    await expect(browserResult).resolves.toBe(client);
    expect(connectSpy).toHaveBeenNthCalledWith(1, NodeSessionPlatform, options);
    expect(connectSpy).toHaveBeenNthCalledWith(2, BrowserPlatform, options);
    await expect(connectNode(undefined as never)).rejects.toMatchObject({ code: 'invalid_request' });
    await expect(connectBrowser(undefined as never)).rejects.toMatchObject({ code: 'invalid_request' });
  });
  it('exports no token platform internals from either entry', async () => {
    const node = await import('../../../index.js'); const browser = await import('../../../browser.js');
    expect(Object.keys(node)).not.toContain('connectTokenNode');
    expect(Object.keys(node)).not.toContain('TokenWsClient');
    expect(Object.keys(node)).not.toContain('TokenHttpClient');
    expect(Object.keys(browser)).not.toContain('connectTokenBrowser');
    expect(Object.keys(browser)).not.toContain('createNodeTokenPlatform');
    expect(Object.keys(browser)).not.toContain('createBrowserTokenPlatform');
  });
});
