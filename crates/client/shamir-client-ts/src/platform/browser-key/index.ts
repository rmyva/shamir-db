/**
 * Public surface of the browser WebCrypto/IndexedDB key layer.
 */

export type {
  BrowserCredentialRecord,
  BrowserCredentialResult,
  BrowserKeyAlgorithm,
  BrowserKeyCredential,
  BrowserKeyEnvironment,
  BrowserKeySupport,
  BrowserKeyUnsupportedCode,
} from './types.js';

export { defaultCrypto, defaultIndexedDb, detectBrowserKeySupport } from './capability.js';

export {
  browserKeyStoreAvailable,
  clearBrowserCredentials,
  deleteBrowserCredential,
  listBrowserCredentials,
  loadBrowserCredential,
  saveBrowserCredential,
  type BrowserKeyStoreOptions,
} from './store.js';

export {
  browserKeyCredentialSigner,
  deleteBrowserKeyCredential,
  generateBrowserKeyCredential,
  listBrowserKeyCredentials,
  loadBrowserKeyCredential,
  WebCryptoEd25519Credential,
} from './credential.js';
