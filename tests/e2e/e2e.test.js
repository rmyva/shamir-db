/**
 * End-to-end test orchestrator.
 *
 *   1. Spawns a real shamir-server release subprocess against a tempdir.
 *   2. Iterates `tests/*.test.js`, runs each in its own process with its own
 *      `ShamirClient` connection (full TLS+SCRAM) to that server.
 *   3. Tears the server down, exits with the aggregate code.
 *
 * Setup (once):
 *   npm install      # in this dir
 *   npm run build    # builds shamir-server release + .node binding
 *
 * Run:
 *   npm test
 */

'use strict';

const path = require('path');

const { startServer } = require('./helpers/server');
const { runAll } = require('./helpers/runner');

async function main() {
  console.log('Spawning shamir-server (release)...');
  const server = await startServer();
  console.log(`Server bound on ${server.host}:${server.port}.`);

  let exitCode = 0;
  try {
    const { host, port, user, password } = server;
    const summary = await runAll(path.join(__dirname, 'tests'), { host, port, user, password });
    if (summary.fail > 0) exitCode = 1;
  } catch (e) {
    console.error('\n❌ Orchestrator failed:', e.message || e);
    console.error('\n--- server logs ---\n' + server.logs());
    exitCode = 2;
  } finally {
    await server.stop();
  }

  process.exit(exitCode);
}

main().catch((e) => {
  console.error('Fatal:', e);
  process.exit(3);
});
