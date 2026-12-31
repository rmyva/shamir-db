/**
 * Vitest setup: hide the global `fetch` from argon2-browser, which the browser
 * platform uses. Under Node its loader would `fetch` the WASM file by path.
 * The Node platform does not use that loader (`platform/connect/argon2-node.ts`).
 * A test of another package that may need it finds it as `nodeFetch`.
 */

// eslint-disable-next-line @typescript-eslint/no-explicit-any
const scope = globalThis as any;
scope.nodeFetch = scope.fetch;
scope.fetch = undefined;
