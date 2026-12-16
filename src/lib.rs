//! Request-scoped key-value storage for Rust, shaped like the
//! [`request_store`](https://github.com/steveklabnik/request_store) gem.
//!
//! A request often needs a few values to travel with it: the request id, the
//! current user, a trace tag. Passing a bag through every function signature is
//! noisy; a global is wrong. This crate gives you a store scoped to one future.
//!
//! ```
//! # #[tokio::main]
//! # async fn main() {
//! let seen = request_store::scope(async {
//!     assert!(request_store::is_active());
//!     assert!(request_store::set("user_id", 42));
//!     request_store::get("user_id")
//! }).await;
//!
//! assert_eq!(seen, Some(serde_json::json!(42)));
//! // The store is gone once the scope future finishes.
//! assert!(!request_store::is_active());
//! assert_eq!(request_store::get("user_id"), None);
//! # }
//! ```
//!
//! Values are [`serde_json::Value`]s in a [`BTreeMap`], so keys are ordered and
//! any JSON value fits. Use [`get_str`] when you only want string values.
//!
//! # Outside a scope
//!
//! Every function is safe to call outside [`scope`]. [`set`] and [`clear`]
//! return `false`, [`get`], [`get_str`], [`remove`] and [`snapshot`] return
//! `None`, [`contains`] and [`is_active`] return `false`. Nothing panics.
//!
//! # Scope rules
//!
//! - [`scope`] starts an empty store for the future passed to it. When the
//!   future finishes, the store (and every value in it) is dropped.
//! - A nested [`scope`] starts with an empty store; when it finishes, the outer
//!   store and its values are restored.
//! - Two futures wrapped in [`scope`] are isolated even when polled by the same
//!   task (for example with `tokio::join!`).
//! - Tasks spawned with [`tokio::spawn`] do **not** inherit the store. This is
//!   how Tokio task-locals work. Pass values to spawned work explicitly.
//! - There is no locking and no lock held across an `.await`: each call borrows
//!   the store for the duration of one synchronous operation.
//!
//! # axum middleware
//!
//! With the `axum` feature, [`middleware`] wraps each request in a fresh scope,
//! and stores `method`, `path` and (when present and valid UTF-8) the trimmed
//! `x-request-id` header as `request_id`. After the handler returns, a
//! `request_id` that is still a JSON string and a valid header value is written
//! to the `x-request-id` response header; a missing, non-string or invalid
//! value is not written (a compiled example is on [`middleware`]):
//!
//! ```rust,ignore
//! use axum::{middleware, routing::get, Router};
//!
//! async fn handler() -> String {
//!     format!(
//!         "{} {} ({})",
//!         request_store::get_str("method").unwrap_or_default(),
//!         request_store::get_str("path").unwrap_or_default(),
//!         request_store::get_str("request_id").unwrap_or_else(|| "none".to_owned()),
//!     )
//! }
//!
//! let app: Router = Router::new()
//!     .route("/hello", get(handler))
//!     .layer(middleware::from_fn(request_store::middleware));
//! # let _ = app;
//! ```

#![forbid(unsafe_code)]
#![warn(missing_docs)]

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::future::Future;

use serde_json::Value;

tokio::task_local! {
    static STORE: RefCell<BTreeMap<String, Value>>;
}

/// Run `future` with a fresh, empty request store.
///
/// Values set inside the future are visible only inside it and are dropped when
/// it finishes. A nested `scope` starts empty and restores the outer store
/// afterwards.
///
/// ```
/// # #[tokio::main]
/// # async fn main() {
/// let inner = request_store::scope(async {
///     request_store::set("layer", "outer");
///     let snapshot = request_store::scope(async {
///         assert_eq!(request_store::get("layer"), None);
///         request_store::set("layer", "inner");
///         request_store::snapshot().unwrap()
///     })
///     .await;
///     assert_eq!(request_store::get_str("layer").as_deref(), Some("outer"));
///     snapshot
/// })
/// .await;
///
/// assert_eq!(inner.len(), 1);
/// assert_eq!(inner["layer"], "inner");
/// # }
/// ```
pub async fn scope<F: Future>(future: F) -> F::Output {
    STORE.scope(RefCell::new(BTreeMap::new()), future).await
}

/// Store `value` under `key` in the current scope.
///
/// Returns `true` when the value was stored and `false` when there is no active
/// scope. Storing an existing key replaces its value.
pub fn set(key: impl Into<String>, value: impl Into<Value>) -> bool {
    let key = key.into();
    let value = value.into();
    STORE
        .try_with(|store| {
            store.borrow_mut().insert(key, value);
        })
        .is_ok()
}

/// Read the value stored under `key`, if any.
///
/// Returns `None` outside a scope and for missing keys.
pub fn get(key: &str) -> Option<Value> {
    STORE
        .try_with(|store| store.borrow().get(key).cloned())
        .ok()
        .flatten()
}

/// Read the value stored under `key` as a string.
///
/// Returns `Some` only when the stored value is a JSON string. Numbers,
/// booleans, arrays, objects and `null` return `None`, as does a missing key or
/// no active scope. Use [`get`] for other types.
pub fn get_str(key: &str) -> Option<String> {
    match get(key)? {
        Value::String(value) => Some(value),
        _ => None,
    }
}

/// Remove `key` from the current scope and return its previous value.
///
/// Returns `None` when the key is missing or there is no active scope.
pub fn remove(key: &str) -> Option<Value> {
    STORE
        .try_with(|store| store.borrow_mut().remove(key))
        .ok()
        .flatten()
}

/// Return `true` when `key` exists in the current scope.
pub fn contains(key: &str) -> bool {
    STORE
        .try_with(|store| store.borrow().contains_key(key))
        .unwrap_or(false)
}

/// Remove every entry from the current scope.
///
/// Returns `true` when a scope was active and cleared, `false` outside a scope.
pub fn clear() -> bool {
    STORE
        .try_with(|store| {
            store.borrow_mut().clear();
        })
        .is_ok()
}

/// Return `true` when a request store is active in the current future.
pub fn is_active() -> bool {
    STORE.try_with(|_| ()).is_ok()
}

/// Return a sorted copy of every entry in the current scope.
///
/// Returns `None` outside a scope. The returned map is a snapshot: changing it
/// does not change the store.
pub fn snapshot() -> Option<BTreeMap<String, Value>> {
    STORE.try_with(|store| store.borrow().clone()).ok()
}

/// axum middleware that gives every request its own store.
///
/// Inside a fresh scope it stores:
///
/// - `method`: the request method, e.g. `"GET"`;
/// - `path`: the request path without the query string, e.g. `"/posts"`;
/// - `request_id`: the trimmed `x-request-id` request header, only when the
///   header is present and valid UTF-8.
///
/// After the handler returns, a stored `request_id` that is a JSON string and
/// a valid header value is written to the `x-request-id` response header. A
/// missing, non-string or invalid value is not written, and any header already
/// on the response is left unchanged. Handlers can read and change the same
/// store with [`get`], [`set`] and the other functions in this crate.
///
/// ```rust,no_run
/// use axum::{middleware, routing::get, Router};
///
/// async fn handler() -> String {
///     request_store::get_str("request_id").unwrap_or_else(|| "none".to_owned())
/// }
///
/// let app: Router = Router::new()
///     .route("/hello", get(handler))
///     .layer(middleware::from_fn(request_store::middleware));
/// # let _ = app;
/// ```
#[cfg(feature = "axum")]
pub async fn middleware(
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    let method = req.method().as_str().to_owned();
    let path = req.uri().path().to_owned();
    let request_id = req
        .headers()
        .get("x-request-id")
        .and_then(|value| value.to_str().ok())
        .map(|value| value.trim().to_owned());

    scope(async move {
        set("method", method);
        set("path", path);
        if let Some(request_id) = request_id {
            set("request_id", request_id);
        }

        let mut response = next.run(req).await;

        if let Some(request_id) = get_str("request_id") {
            if let Ok(value) = axum::http::HeaderValue::from_str(&request_id) {
                response
                    .headers_mut()
                    .insert(axum::http::HeaderName::from_static("x-request-id"), value);
            }
        }

        response
    })
    .await
}
