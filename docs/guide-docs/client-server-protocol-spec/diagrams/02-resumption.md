# Активация и переподключение

Точные поля кадров — в [SESSION_RESUMPTION.md](../SESSION_RESUMPTION.md).

## Активация после входа по паролю

```mermaid
sequenceDiagram
    participant C as Client
    participant S as Server
    S->>C: auth_ok (подписанный session_id)
    S->>C: activation challenge (0x20)
    C->>C: holder_key = HKDF(client_key, SHA256(auth_message))
    C->>S: activation confirm (0x21), HMAC
    S->>S: проверка MAC, создание сессии, лимит на пользователя
    alt принято
        S->>C: activation grant (0x22)
    else отказ
        S--xC: закрытие без grant
    end
    C->>S: подписанный запрос, sequence = 0
```

## Переподключение

```mermaid
sequenceDiagram
    participant C as Client
    participant S as Server
    C->>S: reconnect request (0x30), handle
    S->>S: живое поколение? те же audience, binding_mode, Origin?
    S->>C: reconnect challenge (0x31), подпись сервера
    C->>C: подпись, pin, срок, nonce, поколение, привязка к каналу
    C->>S: reconnect proof (0x32)
    S->>S: проверка ключа, смена поколения (один победитель), каталог
    alt принято
        S->>C: reconnect grant (0x33)
        Note over C,S: новые handle, generation и nonce, sequence снова с 0
    else отказ
        S--xC: закрытие, нужен обычный вход
    end
```
