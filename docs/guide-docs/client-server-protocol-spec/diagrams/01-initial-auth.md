# 01 — Initial Auth (full SCRAM)

Full SCRAM-Argon2id handshake с channel binding и Ed25519 server identity. См. AUTH_PROTOCOL §2-§5.

```mermaid
sequenceDiagram
    autonumber
    participant C as Client
    participant T as TLS 1.3
    participant S as Server
    participant DB as SystemStore

    Note over C,T: Pre-condition: client has a configured pin or explicit TOFU enrollment<br/>(URI pin, known_hosts, or embedded in bundle)

    C->>T: TCP/TCP+TLS connect
    T->>T: TLS 1.3 handshake (cert не верифицируется по CA)
    Note over C,S: TLS exporter извлечён обеими сторонами<br/>(label="EXPORTER-ShamirDB-AUTH-v1", L=32)

    C->>S: auth_init { user, client_nonce(32), binding_mode=0x01, version=2 }

    alt auth_init.version is not 2 (including v1)
        Note over S: Reject before user lookup or Argon2id
        S--xC: close after auth_init (no challenge or application bytes)
    else version 2

    rect rgb(255, 230, 230)
    Note over S: binding_mode policy checked before challenge<br/>(login proof verification runs no server-side password KDF)
    S->>S: Reject silently если binding_mode не входит в listener policy
    end

    S->>DB: lookup user by username_nfc
    alt user exists
        DB-->>S: { stored_key, server_key, salt, kdf_params }
    else user not found
        Note over S: HKDF fake_blob (constant-time):<br/>HKDF(server_secret, "SHAMIR-FAKE-SALT-v1", username, L=80)
    end

    S->>C: challenge_v2 [salt, kdf_params, server_nonce(32), server_pub_key,<br/>challenge_sig, challenge_rotation] (MessagePack array, exactly 9 elements)

    rect rgb(220, 255, 220)
    Note over C: Validate exact v2 challenge layout and KDF bounds<br/>Verify challenge_sig; if configured, verify signer against pin<br/>or a valid rotation chain anchored by that pin; TOFU verifies challenge<br/>before Argon2id and captures the pin after final identity verification<br/>Any fail → close before Argon2id; send no proof/application bytes
    end

    rect rgb(230, 240, 255)
    Note over C: Only after successful identity check: Argon2id (~2s, 128 MB):<br/>salted_pw = Argon2id(password, salt, kdf_params)<br/>client_key = HMAC(salted_pw, "Client Key")<br/>server_key = HMAC(salted_pw, "Server Key")<br/>stored_key = SHA256(client_key)<br/>auth_message = §4.1 (supported_version=2)<br/>client_signature = HMAC(stored_key, auth_message)<br/>client_proof = client_key XOR client_signature<br/>zeroize: password, salted_pw, client_key
    end

    C->>S: client_proof { bytes(32) }

    rect rgb(255, 240, 220)
    Note over S: Verify (constant-time, real OR fake path):<br/>client_signature = HMAC(stored_key OR fake_stored_key, auth_message)<br/>recovered = client_proof XOR client_signature<br/>ok = ConstantTimeEq(SHA256(recovered), stored_key)<br/><br/>ALWAYS compute (anti-timing):<br/>server_signature = HMAC(server_key OR fake_server_key, auth_message)<br/>session_id = random(32)<br/>identity_input = "SHAMIR-IDENTITY-v1" || SHA256(server_pub) ||<br/>                 transport_kind || binding_mode || tls_exporter ||<br/>                 auth_message || session_id || u64_be(expires_at_ns)<br/>identity_sig = Ed25519::sign(server_priv, identity_input)
    end

    alt ok == true
        Note over S: Insert Session into in-memory SessionStore<br/>(DashMap, NOT persisted — §7.7)<br/>Reset auth_failures[(subnet, user_hash)] (durable, IMPL §1.3)
        S->>C: auth_ok { server_signature, server_pub_key, identity_sig,<br/>session_id, expires_at_ns,<br/>resumption_ticket?, resumption_expires_at_ns?,<br/>rotation_in_progress?, kdf_upgrade_required? }
    else ok == false
        S->>DB: increment auth_failures[(subnet, user_hash)]<br/>backoff: 100ms × 2^N
        Note over S: Latency padding до target_constant_time<br/>(50ms floor + uniform[0,25] jitter)
        S--xC: error { authentication_failed }
    end

    rect rgb(220, 255, 220)
    Note over C: After client_proof, verify server_signature; require<br/>auth_ok.server_pub_key == challenge.server_pub_key; verify_strict(identity_sig)<br/>Publish TOFU pin only after final identity verification
    end

    Note over C,S: Active session — все запросы { sid, req } ↔ { rid, res }
    end
```

## Ключевые свойства

- **binding_mode policy** — checked before challenge (шаг 4); login proof verification runs no server-side password KDF
- **Constant-time fake path** (шаг 6) — anti-enumeration через HKDF
- **All three crypto operations always computed** (шаг 9) — устраняет timing oracle
- **Latency padding** на negative path — устраняет real/fake distinguisher на microsecond уровне
- **Reset on success** — auth_failures очищается для (subnet, user_hash)
- **Identity and downgrade gate** — server accepts only handshake v2; a v1 hello is rejected before user lookup or Argon2id, then closed after `auth_init` without application bytes. The client validates challenge signature and KDF bounds before Argon2id; a configured pin or anchored chain is checked when present. TOFU pin capture waits until final identity verification.
- **Argon2id** — runs only after successful challenge identity verification; then client sends proof

## Edge cases

- **Pre-state GC:** state без proof через `HANDSHAKE_TIMEOUT` (≥15s) → drop
- **Server-side Argon2id:** login proof-verify runs NO server-side Argon2id and never refuses login on semaphore exhaustion; the Argon2 permit applies only to privileged user-creation derivation (AUTH §8.1)
- **Rate limit per subnet:** `security.auth_init_rate_per_second` (по умолчанию `10/sec`, допустимо `1..=100_000`) → соединение закрывается без тела ответа, пишется `tracing::info!` и audit-событие `rate_limited`, инкрементируется `auth_attempts_total{result="rate_limited"}`; ошибка `rate_limited` клиенту не возвращается
- **Throttle перед первым кадром:** тот же per-subnet лимит применяется к принятому соединению до чтения первого кадра (`shamir-sync/src/sync/connection/handshake.rs:729-758`), поэтому отсекается и клиент, не приславший ни одного кадра
- **HTTP-коды здесь не описаны:** diagram покрывает только native initial auth; 429 `rate_limited` (по частоте или по отказу в слоте конкурентности) и 503 `server_busy` от HTTP login — в AUTH_PROTOCOL §2.5
- **Lockout** (50 fails/час per (subnet, user)): silent (генерик `authentication_failed`)
- **`rotation_in_progress` в auth_ok** (during overlap window) → клиент handles via §6.5
