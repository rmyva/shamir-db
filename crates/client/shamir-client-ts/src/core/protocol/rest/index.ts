/**
 * Public surface of the REST transport client.
 * Re-exports only; no logic here.
 */

export {
  REST_REQUEST_PROOF_VERSION,
  REST_NONCE_BYTES,
  REST_PING_PATH,
  REST_REQUEST_PATH,
  REST_CONTENT_TYPE,
  REST_AUTH_SCHEME,
  REST_HEADER_AUTHORIZATION,
  REST_HEADER_NONCE,
  REST_HEADER_PROOF,
  REST_HEADER_REQUEST_ID,
  REST_AUDIENCE_PREFIX,
  isCanonicalAuthority,
  restAudienceForAuthority,
  isRestAudience,
  parseRestNonce,
  encodeRestNonce,
  encodeAuthorizationHeader,
  encodeRestProofHeader,
  parseRestRequestIdHeader,
  encodeRestRequestIdHeader,
  buildRestRequestProofTranscript,
  buildRestRequestHeaders,
  type RestRequestProofFields,
  type RestSessionMaterial,
  type RestSignedRequest,
} from './proof.js';

export { RestSession, type RestSessionHost, type RestSessionOptions } from './session.js';

export {
  RestClient,
  restStatusName,
  type RestFetch,
  type RestFetchResponse,
  type RestClientOptions,
} from './client.js';
