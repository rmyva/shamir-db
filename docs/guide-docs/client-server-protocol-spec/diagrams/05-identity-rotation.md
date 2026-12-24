# 05 — Server Identity Rotation

> **Не реализовано:** операции смены ключа сервера нет; диаграмма описывает задуманный
> протокол (AUTH_PROTOCOL.md §12.2). Действия при утечке — IMPLEMENTATION_GUIDE.md §5.3.

Ed25519 server identity rotation с overlap window и orphan client recovery. См. AUTH §6.4-§6.5, §12.2.

## Part A: Active session (broadcast)

```mermaid
sequenceDiagram
    autonumber
    participant Adm as Admin (active session)
    participant S as Server
    participant DB as SystemStore
    participant C1 as Client 1<br/>(active, pinned old_pub)
    participant C2 as Client 2<br/>(active, pinned old_pub)

    Adm->>S: rotateServerIdentity {} (admin command)

    rect rgb(255, 230, 230)
    Note over S: Pre-condition (NORMATIVE):<br/>now_ns < server_ed25519_rotation_until_ns<br/>→ reject с rotation_in_progress_already<br/>(защита от двойной rotation lockout)
    end

    rect rgb(255, 240, 220)
    Note over S,DB: Atomic store:<br/>previous_pub = current_pub<br/>previous_priv = current_priv<br/>current_pub, current_priv = Ed25519::generate()<br/>rotation_until_ns = now_ns + 7 days
    S->>DB: persist atomic
    DB-->>S: ok
    end

    S->>Adm: ok { new_pub, transition_until_ns }

    par Per-recipient broadcast (NO sig caching)
        rect rgb(230, 240, 255)
        Note over S: signed_by_old_C1 = Ed25519::sign(previous_priv,<br/>  "SHAMIR-ROTATE-v1" ||<br/>  SHA256(old_pub) ||<br/>  new_pub ||<br/>  u64_be(transition_until_ns) ||<br/>  recipient_session_id_C1)
        end
        S->>C1: identity_rotation { old_pub, new_pub,<br/>transition_until_ns,<br/>recipient_session_id = C1.sid,<br/>signed_by_old_C1 }
    and
        S->>C2: identity_rotation { ..., recipient_session_id = C2.sid,<br/>signed_by_old_C2 (different sig!) }
    end

    rect rgb(220, 255, 220)
    Note over C1: Verify в указанном порядке (any fail → disconnect):<br/>(a) ConstantTimeEq(SHA256(old_pub), pinned_hash)<br/>(b) ConstantTimeEq(recipient_session_id, my_session_id)<br/>(c) Ed25519::verify_strict(old_pub, payload, signed_by_old)<br/>(d) transition_until_ns > now_ns + 60s — overlap valid<br/>(e) transition_until_ns ≤ now_ns + 7 days + 1h skew<br/>     (HIGH-2: upper bound vs leaked-key forge)
    end

    alt Interactive client
        Note over C1: Show prompt:<br/>"Server identity rotated.<br/>OLD: <fingerprint old_pub><br/>NEW: <fingerprint new_pub><br/>Until: <transition_until><br/>Confirm? [y/N]"
        Note over C1: User confirms → update pin to SHA256(new_pub)
    else Non-interactive (CI/script)
        Note over C1: fail-closed без --accept-rotation flag<br/>(operator must set flag explicitly)
    end

    Note over S: Через transition_until_ns<br/>background task: zeroize previous_priv,<br/>previous_pub = NULL,<br/>rotation_until_ns = NULL<br/>→ rotateServerIdentity снова доступен
```

The active-session broadcast in Part A is unchanged. Part B is the full-SCRAM
v2 initial-auth flow: an old-key-pinned client sends `auth_init.version = 2`;
the server sends its challenge rotation chain, the client verifies it before
Argon2id, then continues proof and the existing `auth_ok` recovery flow. A v1
hello is rejected before user lookup or Argon2id, then closed after
`auth_init` without application bytes; the server does not send the six-element
legacy challenge.

```mermaid
sequenceDiagram
    autonumber
    participant C as Orphan Client<br/>(pinned old_pub, was offline)
    participant S as Server<br/>(during overlap window)
    participant U as User (interactive)

    Note over C: Имеет pinned_hash = SHA256(old_pub)<br/>Не получал identity_rotation event (был offline)

    C->>S: TCP+TLS connect, auth_init (version=2)

    rect rgb(255, 240, 220)
    Note over S: Server detect overlap window:<br/>server_ed25519_rotation_until_ns > now_ns AND previous_pub != NULL<br/><br/>Build signed challenge with current_pub and challenge_rotation:<br/>previous_pub, transition_until_ns, rotation_proof = sign(previous_priv,<br/>  "SHAMIR-ROTATE-PROOF-v1" || SHA256(previous_pub) ||<br/>  current_pub || u64_be(transition_until_ns))<br/>challenge_sig signs the complete challenge transcript with current_priv
    end

    S->>C: challenge_v2 [salt, kdf_params, server_nonce, current_pub,<br/>challenge_sig, challenge_rotation]

    rect rgb(220, 255, 220)
    Note over C: BEFORE Argon2id and client_proof:<br/>Verify challenge_sig with current_pub ✓<br/>If configured pin matches current_pub, accept direct match<br/>Otherwise require SHA256(previous_pub) == pinned_hash ✓<br/>Verify rotation_proof with previous_pub ✓<br/>Verify transition deadline is in-window ✓<br/>Any failure → close; send no password-derived application bytes
    end

    C->>C: Argon2id, build auth_message (supported_version=2), client_proof
    C->>S: client_proof

    rect rgb(255, 240, 220)
    Note over S: Verify proof; compute final server_signature and identity_sig<br/>over current_pub, transcript, session_id, and expiry
    end

    S->>C: auth_ok { server_signature, server_pub_key=current_pub,<br/>identity_sig, session_id, expires_at_ns,<br/>rotation_in_progress: { previous_pub, identity_sig_previous,<br/>transition_until_ns, rotation_proof } }

    rect rgb(220, 255, 220)
    Note over C: After proof: verify server_signature; require<br/>auth_ok.server_pub_key == challenge.current_pub; verify_strict(identity_sig)<br/>Then handle rotation_in_progress per existing recovery policy
    end

    rect rgb(255, 230, 230)
    Note over C: ⚠ NEVER auto-update pin
    end

    alt Interactive
        C->>U: Show prompt:<br/>"Server identity rotated.<br/>Old fingerprint: <SHA256(previous_pub)><br/>New fingerprint: <SHA256(current_pub)><br/>Transition until: <date><br/>Verify out-of-band! Trust new identity? [y/N]"
        U->>C: confirm
        C->>C: update pin = SHA256(current_pub)
        Note over C: Continue session
    else Non-interactive (CI/script)
        Note over C: fail-closed → disconnect, exit code != 0<br/>operator must verify out-of-band and re-pin
    end
```

## ⚠ Security caveat: leaked previous_priv

`rotation_proof` proves only possession of `previous_priv`; it does not prove
server legitimacy if that key was compromised.

**Attack:**

```mermaid
sequenceDiagram
    participant Att as Attacker<br/>(имеет leaked previous_priv +<br/>network MITM position)
    participant C as Orphan client<br/>(pinned old_pub)

    Att->>Att: Generate (att_pub, att_priv)
    Att->>Att: Forge challenge_sig with att_priv over a challenge naming att_pub
    Att->>Att: Forge rotation_proof = sign(LEAKED_previous_priv,<br/>  "SHAMIR-ROTATE-PROOF-v1" ||<br/>  SHA256(previous_pub) ||<br/>  att_pub ||<br/>  far_future_ts)
    C->>Att: TCP+TLS connect, auth_init (version=2)
    Att->>C: challenge_v2 with att_pub and forged chain
    Note over C: Challenge signature verifies, old pin anchors forged chain,<br/>and deadline passes; client cannot distinguish compromised old key
    C->>Att: client_proof after pre-Argon2id challenge checks
    Att->>C: forged auth_ok with att_pub
    Note over C: Final checks can pass because previous_priv was leaked;<br/>operator must verify new identity out-of-band before re-pinning
    
    alt User accepts without out-of-band verification
        Note over C: Pin updated to SHA256(att_pub)<br/>Permanent MITM!
    else User verifies out-of-band
        Note over C: Operator detects fingerprint mismatch<br/>and declines → disconnect
    end
```

## Mitigations

1. **Operators MUST verify through an independent trusted channel** before accepting a planned key change.
2. On suspected compromise of `previous_priv`, use emergency rotation rather than planned overlap rotation; perform manual out-of-band re-pinning.
3. Never silently update a pin; interactive recovery requires explicit operator verification and non-interactive clients fail closed.
4. Keep the transition deadline within the configured overlap window.
5. A second rotation remains blocked during the overlap window (see Part A).
