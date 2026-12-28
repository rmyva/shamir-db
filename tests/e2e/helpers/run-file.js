/**
 * Child process of `runner.js`: one test file over its own connection.
 * Arguments: the file and the server as JSON.
 */

'use strict';

const { ShamirClient } = require('@shamir/client-node');
const fixtures = require('./fixtures');
const { runTests } = require('./runner');

async function main() {
  const file = process.argv[2];
  const server = JSON.parse(process.argv[3]);
  const client = await ShamirClient.connect({
    host: server.host,
    port: server.port,
    serverName: 'localhost',
    username: server.user,
    password: server.password,
    acceptNewHost: true,
  });
  await runTests(file, { client, server, fixtures }, (result) => process.send(result));
  // A session left behind counts against the user's cap of 16 for a minute.
  await client.logout().catch(() => {});
  await client.close().catch(() => {});
  process.send({ done: true }, () => process.exit(0));
}

main().catch((e) => {
  console.error('Test file failed to run:', e);
  process.exit(1);
});
