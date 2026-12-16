# request-store

[![CI](https://github.com/Bindles/request-store/actions/workflows/ci.yml/badge.svg)](https://github.com/Bindles/request-store/actions/workflows/ci.yml)

Request-scoped key-value storage for Rust, built on Tokio task-locals.

**Ports:** the [`request_store`](https://github.com/steveklabnik/request_store)
gem.

Part of [#rustports](https://github.com/Bindles/bindles#rust-ports-rustports).

Online: [GitHub][port-repo] · [Docs][port-docs] ·
[How and why][port-blog] · [Map][port-map].

[port-repo]: https://github.com/Bindles/request-store
[port-docs]: https://bindles-rust-ports-7k5h3q.freebuff.site/docs/request-store
[port-blog]: https://bindles-rust-ports-7k5h3q.freebuff.site/blog/request-store-how-and-why
[port-map]: https://github.com/Bindles/bindles#rust-ports-rustports

## Install

Not on crates.io yet. Use a git dependency:

```toml
[dependencies]
request-store = { git = "https://github.com/Bindles/request-store" }
```

Enable `features = ["axum"]` to add the middleware below.

Default dependencies: `tokio`, `serde_json`.

## Quick start

```rust
#[tokio::main]
async fn main() {
    let user = request_store::scope(async {
        request_store::set("user_id", 42);
        request_store::get("user_id")
    })
    .await;

    assert_eq!(user, Some(serde_json::json!(42)));
    assert_eq!(request_store::get("user_id"), None); // scope ended
}
```

## API

| Item | What it does |
|---|---|
| `scope(future).await` | Runs `future` with a fresh, empty store; drops it afterwards |
| `set(key, value) -> bool` | Stores any JSON value; `false` when no scope is active |
| `get(key) -> Option<Value>` | Clone of the stored value |
| `get_str(key) -> Option<String>` | Stored value only when it is a JSON string |
| `remove(key) -> Option<Value>` | Removes and returns the previous value |
| `contains(key) -> bool` | True when the key exists |
| `clear() -> bool` | Empties the active store; `false` when no scope is active |
| `is_active() -> bool` | True inside a `scope` |
| `snapshot() -> Option<BTreeMap<String, Value>>` | Sorted copy of all entries |

Values are `serde_json::Value` in a `BTreeMap`, so keys are ordered and any JSON
value fits (strings, numbers, booleans, arrays, objects, null). `get_str` returns
`None` for non-string values; use `get` and convert for those.

Outside a `scope`, every function is a safe no-op: `set`/`clear`/`contains`/
`is_active` return `false`, and `get`/`get_str`/`remove`/`snapshot` return
`None`.

## Values and lifecycle

```rust
#[tokio::main]
async fn main() {
    request_store::scope(async {
        request_store::set("count", 2);
        request_store::set("user", "ada");
        assert_eq!(request_store::get_str("user").as_deref(), Some("ada"));
        assert_eq!(request_store::get_str("count"), None); // not a string
        assert_eq!(request_store::remove("count"), Some(serde_json::json!(2)));
        assert!(!request_store::contains("count"));
        request_store::set("other", true);
        let snapshot = request_store::snapshot().unwrap();
        assert_eq!(snapshot.len(), 2);
        assert!(request_store::clear());
        assert!(request_store::snapshot().unwrap().is_empty());
    })
    .await;
}
```

A nested `scope` starts empty and restores the outer values when it ends. Each
concurrent future has its own store, while values are dropped when the scope
future finishes.

## axum middleware

Enable the `axum` feature:

```toml
[dependencies]
request-store = { git = "https://github.com/Bindles/request-store", features = ["axum"] }
axum = "0.8"
```

```rust
use axum::{middleware, routing::get, Router};

async fn handler() -> String {
    let id = request_store::get_str("request_id").unwrap_or_else(|| "none".to_owned());
    format!("request {id} on {} {}", request_store::get_str("method").unwrap(), request_store::get_str("path").unwrap())
}

let app: Router = Router::new()
    .route("/hello", get(handler))
    .layer(middleware::from_fn(request_store::middleware));
```

For each request the middleware starts a fresh scope, stores:

- `method` — the request method (`GET`, `POST`, ...);
- `path` — the request path without the query string;
- `request_id` — the trimmed `x-request-id` request header, when that header is
  present and valid UTF-8.

It then runs the handler inside the scope. After the handler returns, if
`request_id` is still stored as a JSON string and forms a valid header value,
it is written to the `x-request-id` response header. A missing, non-string or
invalid value is not written, and an existing response header set by the
handler is left untouched. Handlers can read and change the same store with
`get`, `set`, `remove`, `clear`, and `snapshot`.

## Behaviour notes and divergences

- **Not a thread-local.** The gem uses `Thread.current`; this crate uses Tokio
  task-locals, so concurrent requests on one thread each see their own store.
- **JSON values.** The gem allows any Ruby object; here values are JSON so they
  stay simple and sendable. There is no typed getter beyond `get_str`.
- **Empty header is trimmed to `""`.** An `x-request-id` of only whitespace is
  valid UTF-8, so it is stored as `""` and echoed as an empty header, following
  the "store the trimmed header" rule literally.
- **Response header overwrite.** When `request_id` is stored as a string and
  is a valid header value, the middleware inserts `x-request-id` on the
  response, replacing any value the handler set. Removing `request_id`,
  replacing it with a non-string, or storing control characters/invalid bytes
  means no header is written and any handler-set header stays as-is.
- **Invalid header bytes are ignored.** A non-UTF-8 `x-request-id` request
  header does not set `request_id`; the request still runs normally. A
  whitespace-only header is trimmed to `""` and echoed as an empty header.

## Limits

- Spawned tasks (`tokio::spawn`) do not inherit the store. Pass values to
  spawned work explicitly.
- Spawning a task from inside a scope and waiting for it inside that scope is
  fine: the spawned task sees no store, and the parent keeps its own.
- Task-locals are per future `scope`, not per OS thread; do not expect values
  to leak into other futures.
- No persistence, no cross-process sharing, no time-to-live. Use a cache or
  database for that.
- `tokio` task-locals require running inside a Tokio runtime.

## Tests

```sh
cargo fmt --all -- --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --all-features
```

Covers scope lifecycle, outside-scope no-ops, replacement and JSON value types,
snapshots, nested scopes (shadow and restore), isolation of concurrent scopes,
spawned-task non-inheritance, and the axum middleware (with and without
`x-request-id`, trimming, header echo, invalid UTF-8, non-string/invalid or
removed handler values, replacing or preserving response headers, concurrency,
fresh store per request and finished responses).

## License

MIT. See [LICENSE](LICENSE).
