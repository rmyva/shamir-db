/**
 * Tiny test runner.
 *
 * Each test file exports `module.exports = async function(ctx) { ... }`.
 * `ctx` carries a connected `client`, a unique-per-file `db` name (the
 * test creates the db itself if it needs one), and the assertion helpers
 * below.
 *
 * Inside a file:
 *
 *   ctx.test('reads after a single insert', async () => {
 *     ...
 *   });
 *
 * The runner collects every `test(...)` call, runs them sequentially,
 * counts pass/fail, prints a summary, and resolves with a non-zero exit
 * code if anything failed.
 *
 * Every file runs in its own process (`run-file.js`): a file that ends its
 * process, or hangs, counts as a failure and the files after it still run.
 */

'use strict';

const { fork } = require('child_process');
const path = require('path');
const fs = require('fs');

const FILE_ENTRY = path.join(__dirname, 'run-file.js');
const FILE_TIMEOUT_MS = 10 * 60 * 1000;

class AssertionError extends Error {
  constructor(message) {
    super(message);
    this.name = 'AssertionError';
  }
}

function assert(cond, message) {
  if (!cond) throw new AssertionError(message || 'expected truthy value');
}
function assertEq(actual, expected, message) {
  if (actual !== expected) {
    throw new AssertionError(
      `${message || 'values differ'}\n  expected: ${JSON.stringify(expected)}\n  actual:   ${JSON.stringify(actual)}`
    );
  }
}
function assertDeepEq(actual, expected, message) {
  const a = JSON.stringify(actual);
  const e = JSON.stringify(expected);
  if (a !== e) {
    throw new AssertionError(
      `${message || 'deep values differ'}\n  expected: ${e}\n  actual:   ${a}`
    );
  }
}
async function assertThrows(fn, predicate, message) {
  let err = null;
  try {
    await fn();
  } catch (e) {
    err = e;
  }
  if (!err) {
    throw new AssertionError(`${message || 'expected to throw'}, but resolved`);
  }
  if (predicate && !predicate(err)) {
    throw new AssertionError(
      `${message || 'thrown error did not match predicate'}: ${err.message}`
    );
  }
  return err;
}

/** Run the tests one file registers, printing and reporting each as it ends. */
async function runTests(filePath, sharedCtx, report) {
  const tests = [];
  const test = (name, fn) => {
    tests.push({ name, fn });
  };
  // Registration-only skip (e.g. `16-replication.test.js`'s ID 8
  // placeholder): the item is reported visibly as skipped and never counts
  // as passed or failed. The callback is never run.
  test.skip = (name) => {
    tests.push({ name, skip: true });
  };
  const ctx = {
    ...sharedCtx,
    test,
    assert,
    assertEq,
    assertDeepEq,
    assertThrows,
  };

  const mod = require(filePath);
  if (typeof mod !== 'function') {
    throw new Error(`Test file ${filePath} must export an async function`);
  }
  await mod(ctx);

  for (const t of tests) {
    if (t.skip) {
      console.log(`  ◌ ${t.name} skipped`);
      report({ skip: true });
      continue;
    }
    const start = Date.now();
    try {
      await t.fn();
      console.log(`  ✓ ${t.name} (${Date.now() - start}ms)`);
      report({ pass: true });
    } catch (e) {
      console.log(`  ✗ ${t.name} (${Date.now() - start}ms)`);
      const msg = (e && (e.message || String(e))) || '?';
      console.log(`    ${msg.split('\n').join('\n    ')}`);
      report({ pass: false });
    }
  }
}

/**
 * Run one file in a child process. Resolves however that process ends, with
 * the results it reported and, when it did not finish the file, why.
 */
function runFile(filePath, server) {
  return new Promise((resolve) => {
    const results = [];
    let done = false;
    const child = fork(FILE_ENTRY, [filePath, JSON.stringify(server)]);
    const timer = setTimeout(() => child.kill('SIGKILL'), FILE_TIMEOUT_MS);
    const settle = (died) => {
      clearTimeout(timer);
      resolve({ results, died });
    };
    child.on('message', (message) => {
      if (message.done) done = true;
      else results.push(message);
    });
    child.on('error', (e) => settle(e.message));
    child.on('close', (code, signal) => {
      if (done && code === 0) settle(null);
      else settle(signal ? `killed by ${signal}` : `exit code ${code}`);
    });
  });
}

async function runAll(testDir, server) {
  const files = fs
    .readdirSync(testDir)
    .filter((f) => f.endsWith('.test.js'))
    .sort()
    .map((f) => path.join(testDir, f));

  const died = [];
  let pass = 0;
  let fail = 0;
  let skipped = 0;

  for (const file of files) {
    const rel = path.relative(process.cwd(), file);
    console.log(`\n${'─'.repeat(60)}\n${rel}\n${'─'.repeat(60)}`);
    const r = await runFile(file, server);
    for (const t of r.results) {
      if (t.skip) skipped += 1;
      else if (t.pass) pass += 1;
      else fail += 1;
    }
    if (r.died !== null) {
      fail += 1;
      died.push(rel);
      console.log(`  ✗ ${rel} did not finish (${r.died})`);
    }
  }

  console.log(`\n${'─'.repeat(60)}\nSummary\n${'─'.repeat(60)}`);
  console.log(`  files:  ${files.length}`);
  console.log(`  passed: ${pass}`);
  console.log(`  failed: ${fail}`);
  console.log(`  skipped: ${skipped}`);
  if (died.length > 0) console.log(`  did not finish: ${died.join(', ')}`);
  return { pass, fail, skipped };
}

module.exports = {
  runAll,
  runTests,
  AssertionError,
  assert,
  assertEq,
  assertDeepEq,
  assertThrows,
};
