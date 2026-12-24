# 10 — Session Lifecycle (state diagram)

State machine от TCP connect до session eviction. См. AUTH §7.

```mermaid
stateDiagram-v2
    [*] --> TLS_Handshake: TCP/WSS connect
    
    TLS_Handshake --> PreAuth: TLS 1.3 OK
    TLS_Handshake --> [*]: TLS fail
    
    state PreAuth {
        [*] --> AwaitInit
        AwaitInit --> AwaitProof: v2 auth_init received,<br/>handshake_state created,<br/>binding_mode policy checked before challenge
        AwaitInit --> [*]: v1 / unsupported version<br/>reject before user lookup and Argon2id;<br/>close after auth_init with no application bytes
        AwaitProof --> AwaitProof: v2 challenge sent<br/>client verifies signature and configured pin/chain before Argon2id
        AwaitInit --> [*]: per-subnet auth_init rate limit<br/>checked before reading auth_init;<br/>increment rate_limited metric, close connection
    }
    
    PreAuth --> [*]: HANDSHAKE_TIMEOUT (≥15s)<br/>handshake_state GC
    PreAuth --> [*]: authentication_failed<br/>(backoff incremented)
    PreAuth --> [*]: TLS layer disconnect
    
    PreAuth --> ActiveSession: client_proof verified,<br/>auth_ok sent,<br/>activation confirmed,<br/>session created<br/>(reset auth_failures)
    
    state ActiveSession {
        [*] --> Idle
        Idle --> Processing: signed request
        Processing --> Idle: response sent
        
        note right of Processing
            §7.5 Per-request validity check:
            if created_at_ns <= 
               user.tickets_invalid_before_ns
            → kicked with session_invalidated
        end note
    }
    
    ActiveSession --> [*]: idle_ttl_expired (15 min)
    ActiveSession --> [*]: max_age_expired (8h)
    ActiveSession --> [*]: смена пароля, отзыв ключа, смена прав, удаление
    ActiveSession --> [*]: Logout / KickSessions
    ActiveSession --> [*]: updateUser (если this user) → §7.5 kicks
    ActiveSession --> [*]: identity_rotation (если client refuses pin update)
    ActiveSession --> [*]: server shutdown
    
    ActiveSession --> Disconnected: TCP/WSS layer close
    Disconnected --> ActiveSession: reconnect (сессия ещё жива)
    Disconnected --> [*]: простой 15 мин, 8 часов<br/>или вытеснение по лимиту
```

## State transitions: terminal events

| Event | Reason in audit | Recovery |
|---|---|---|
| `HANDSHAKE_TIMEOUT` | `auth_aborted{reason="timeout"}` | Client retry |
| `authentication_failed` | `auth_failed` (rate-limited) | Client checks password |
| `idle_ttl_expired` | `session_evicted{reason="idle"}` | Full auth |
| `max_age_expired` | `session_evicted{reason="max_age"}` | Full auth (8h limit absolute) |
| смена пароля, отзыв ключа, смена superuser/replicator или ролей, удаление пользователя (§12.4) | `session_evicted{reason="invalidated"}` | Full auth |
| `updateUser` (per §7.5) | `session_evicted{reason="invalidated"}` | Full re-auth с updated permissions |
| `disconnect` | `session_evicted{reason="disconnect"}` | Reconnect, пока сессия жива, иначе full auth |
| `max_sessions overflow` | `session_evicted{reason="max_sessions_lru"}` | Older session killed |

## Поколения одной сессии

```mermaid
stateDiagram-v2
    [*] --> Live: activation / key login grant<br/>generation 1
    Live --> Live: reconnect<br/>новые handle и nonce, generation + 1
    Live --> [*]: простой, абсолютный срок,<br/>отзыв или вытеснение по лимиту
```

## Per-listener state machine (server-side)

```mermaid
stateDiagram-v2
    [*] --> Listening: server start
    
    state Listening {
        [*] --> AcceptingConnections
        AcceptingConnections --> AcceptingConnections: handshake state in DashMap
    }
    
    Listening --> Listening: warmup_window (60s after restart)<br/>rate_limit /4
    
    Listening --> Identity_Rotation_Active: rotateServerIdentity called (не реализовано)<br/>(rotation_until_ns set,<br/>previous_priv kept for 7 days)
    
    Identity_Rotation_Active --> Identity_Rotation_Active: rotateServerIdentity rejected<br/>(rotation_in_progress_already error)
    
    Identity_Rotation_Active --> Listening: now > rotation_until_ns<br/>(zeroize previous_priv)
    
    Listening --> ShutdownInProgress: SIGTERM/SIGINT
    
    state ShutdownInProgress {
        [*] --> SyncFlush: synchronous flush<br/>lockout_state<br/>(MUST per §1.3 IMPL)
        SyncFlush --> [*]
    }
    
    ShutdownInProgress --> [*]: clean exit
    
    Listening --> [*]: SIGKILL / crash<br/>(up to 5s lockout state lost,<br/>все сессии завершены)
```
