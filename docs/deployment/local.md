# Local deployment

How the craft server listens on a developer machine and how clients reach it.
Architecture: [server.md](../architecture/server.md). The daemon binary that
wires storage and runtime into `craft-server` is delivered with the daemon
crate; this page describes the server's behaviour and configuration.

## Listeners

| Listener | Default | Who may connect |
|---|---|---|
| Unix socket | `<runtime dir>/craft.sock` (`CraftPaths::socket_path()`, for example `/run/user/1000/craft/craft.sock`) | Processes with the daemon's uid |
| TCP (HTTP, WebSocket, SSE) | `127.0.0.1:8787` | Anyone on the machine holding a token (or the local owner on loopback with `auth.mode = "none"`) |
| Windows named pipe | not implemented | Use loopback TCP with a token on Windows |

### Unix socket rules

* The socket's parent directory must be owned by the daemon user and have no
  group/other permission bits (`0700`). It is created `0700` when missing;
  otherwise the server refuses to start.
* The socket file is `0600`.
* Every connection's peer uid (`SO_PEERCRED`) must equal the daemon owner uid;
  other uids are dropped without reading.
* A leftover socket file is replaced only when nothing answers on it; a live
  server or a non-socket file at the path makes startup fail.
* The file is removed on graceful shutdown.

## Configuration

`[server]` of the craft configuration:

```toml
[server]
host = "127.0.0.1"        # loopback by default
port = 8787
unix_socket = "/run/user/1000/craft/craft.sock"   # optional; default is the runtime dir
allow_remote = false      # required to bind a non-loopback address

[server.auth]
mode = "token"            # "none": the local owner may use loopback without a token
```

`ServerConfig::from_craft_config` maps it; limits (frame size, rates, queues,
timeouts) are `craft_server::Limits` with safe defaults.

Safety rules enforced at startup:

* a non-loopback address needs `allow_remote = true` **and** token
  authentication, otherwise the server refuses to start;
* `auth.mode = "none"` only grants the local owner on loopback and unix peers;
* browsers: `Origin` headers must be listed in `allowed_origins`; loopback
  binds require a loopback `Host` header.

### Exposing the server beyond the machine

TLS termination is deliberately out of scope. Bind the server to loopback and
put a reverse proxy (nginx, Caddy, a cloud load balancer) in front of it that
terminates TLS, forwards `Authorization` headers and WebSocket upgrades, and
sets `allowed_origins` for browser clients. Do not bind `0.0.0.0` without it.

## Tokens

The first client uses the local owner credential on the unix socket
(`auth.authenticate {"credentials": {"type": "local_owner"}}`). That identity is
a server administrator and can mint API tokens for other clients:

```json
{"jsonrpc":"2.0","id":1,"method":"auth.token.create",
 "params":{"name":"laptop-web","scopes":["transcript.read"],"expires_at":null},
 "meta":{"idempotency_key":"mint-laptop-web-1"}}
```

The result carries `token` (`ctk_...`) **once**; only a salted SHA-256 digest is
stored (table `api_tokens`), so tokens, their revocation and their last use
survive daemon restarts.
Scopes: `admin` (everything, including `system.shutdown`, `diagnostics.run`,
`/metrics`), or a grant name (`transcript.read`, `debug.inspect`, `trace.read`,
`raw_payload.read`, ...). A caller cannot mint scopes it does not hold.
Revoke with `auth.token.revoke {"token_id": "tok_..."}`: connections using the
token are closed immediately. `auth.token.list` shows your tokens (an admin sees
every user's; `"include_inactive": true` adds revoked and expired ones):
metadata only, never a secret.

A deployment can also declare one token in the configuration, which the daemon
imports at every start (it acts as the local owner, with `admin`):

```toml
[server.auth]
mode = "token"
token = { file = "/etc/craft/server-token" }   # chmod 600; or { env = "CRAFT_TOKEN" }
```

The value may have any shape (for example `openssl rand -hex 32`). With
`mode = "token"` the daemon refuses to start when the reference cannot be
resolved (missing variable, missing file, or a file readable by group or
others). Rotating the value replaces the stored digest; removing the reference
revokes the imported token at the next start. The CLI presents the same
reference (or `CRAFT_TOKEN`) when it connects.

Use a token over HTTP or WebSocket:

```bash
curl -s -H "Authorization: Bearer $CRAFT_TOKEN" -H 'Content-Type: application/json' \
  -d '{"jsonrpc":"2.0","id":1,"method":"system.info","params":{}}' http://127.0.0.1:8787/rpc
curl -s http://127.0.0.1:8787/health
curl -s -H "Authorization: Bearer $ADMIN_TOKEN" http://127.0.0.1:8787/metrics
```

Never put tokens in URLs or logs; the server never logs or echoes them.

## Unix socket by hand

```bash
printf '%s\n' '{"jsonrpc":"2.0","id":1,"method":"system.health","params":{}}' \
  | socat - UNIX-CONNECT:/run/user/1000/craft/craft.sock
```

## Shutdown

`SIGTERM` handling belongs to the daemon; it calls `ServerHandle::shutdown`
with a deadline (default 10 s): connections are told, in-flight requests drain,
the socket file is removed. Sessions keep their durable state and resume when
the daemon restarts.
