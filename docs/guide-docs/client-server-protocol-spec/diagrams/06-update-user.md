# 06 — Update User (admin) + Race Protection

Atomic role update с двухуровневой защитой от race с одновременным входом. См. AUTH §12.5 + §7.5.

```mermaid
sequenceDiagram
    autonumber
    participant Adm as Admin (active session, superuser)
    participant S as Server
    participant DB as SystemStore<br/>(durable)
    participant Sess as sessions<br/>DashMap

    Adm->>S: updateUser { user: "alice", roles: ["read_write"] }

    rect rgb(255, 230, 230)
    Note over S,DB: No-op semantic check:<br/>if roles == None AND nothing changes →<br/>  return { ok: { changes_applied: false } }<br/>(защита от silent DoS via repeated noop calls)
    end

    rect rgb(255, 240, 220)
    Note over S,DB: Atomic procedure (single transaction):<br/><br/>Step 1: Update user.roles → persist (durable)<br/>Step 2: Set user.tickets_invalid_before_ns = now_ns → persist (durable)<br/>Step 3: PERSIST BARRIER<br/>        (subsequent reads видят new value — критично!)<br/>Step 4: Snapshot active sessions matching user_id<br/>Step 5: Kill snapshotted sessions (close TCP)<br/>Step 6: Audit event roles_changed
    S->>DB: Step 1+2: persist atomically
    DB-->>S: barrier complete
    S->>Sess: Step 4-5: snapshot+kill
    end

    S->>Adm: ok { changes_applied: true }
```

## Race scenario: login escapes snapshot

```mermaid
sequenceDiagram
    autonumber
    participant C as Alice's mobile
    participant S as Server
    participant Adm as Admin (concurrent)

    par Concurrent
        Adm->>S: updateUser { user: "alice", roles: ["readonly"] }
        Note over S: roles и tickets_invalid_before_ns = 11 сохранены
    and
        C->>S: вход, сессия с created_at_ns = 11
    end
    Note over S: сессия не попала в snapshot и не закрыта
    C->>S: подписанный запрос
    Note over S: §7.5: created_at_ns(11) <= tickets_invalid_before_ns(11)
    S--xC: error { session_invalidated }
    Note over C: нужен новый вход с новыми правами
```

Переподключение эту проверку не обходит: оно сохраняет `created_at_ns`
первичного входа и перечитывает пользователя из каталога.

## Defence layers summary

| Layer | Защита |
|---|---|
| **Per-request validity check** (§7.5) | `session.created_at_ns <= tickets_invalid_before_ns` → kick. Catches sessions created **between** updateUser persist and snapshot/kill (escape window). |
| **Persist barrier** (Step 3) | Memory-store consistency: subsequent reads MUST see new tickets_invalid_before_ns. Without it, Step 4 snapshot might see stale value. |
| **Eager snapshot/kill** (Step 4-5) | Best-effort immediate eviction. Required для immediate TCP close. |
| **No-op semantic** | `roles=None` без changes → no invalidation. Защита от silent DoS via repeated noop. |

## Why both Steps 4-5 AND §7.5?

**Без §7.5** — Step 4-5 alone insufficient: race window между Step 3 (persist) и Step 4 (snapshot) позволяет new sessions slip through.

**Без Step 4-5** — §7.5 alone: session lives до next request. Idle session с stale permissions могла бы сидеть до 15 минут. Step 4-5 = best-effort immediate close.

**Both вместе:**
- Step 4-5: immediate kill для observable sessions
- §7.5: catch-all для escape sessions на их first subsequent request

Cost для §7.5 — один `u64 ≤` compare per request. Тривиально.

## Аналогичные операции

Те же двухуровневые защиты применяются для:
- смены пароля и изменения флагов superuser/replicator (§12.4)
