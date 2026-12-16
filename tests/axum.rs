#![cfg(feature = "axum")]

use axum::body::Body;
use axum::http::{HeaderValue, Request, StatusCode};
use axum::middleware;
use axum::routing::{get, post};
use axum::Router;
use tower::ServiceExt;

async fn echo_store() -> String {
    let method = request_store::get_str("method").unwrap_or_else(|| "none".to_owned());
    let path = request_store::get_str("path").unwrap_or_else(|| "none".to_owned());
    let request_id = request_store::get_str("request_id").unwrap_or_else(|| "none".to_owned());
    format!(
        "{method}|{path}|{request_id}|{}",
        request_store::is_active()
    )
}

async fn count_visits() -> String {
    let visits = request_store::get("visits")
        .and_then(|value| value.as_i64())
        .unwrap_or(0)
        + 1;
    request_store::set("visits", visits);
    visits.to_string()
}

fn app() -> Router {
    Router::new()
        .route("/hello", get(echo_store))
        .route("/items", post(echo_store))
        .route("/count", get(count_visits))
        .layer(middleware::from_fn(request_store::middleware))
}

async fn body_string(response: axum::response::Response) -> String {
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    String::from_utf8(bytes.to_vec()).unwrap()
}

#[tokio::test]
async fn stores_method_path_and_trims_and_echoes_request_id() {
    let request = Request::builder()
        .method("GET")
        .uri("/hello?ignored=1")
        .header("x-request-id", "  abc-123  ")
        .body(Body::empty())
        .unwrap();

    let response = app().oneshot(request).await.unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response
            .headers()
            .get("x-request-id")
            .unwrap()
            .to_str()
            .unwrap(),
        "abc-123"
    );
    assert_eq!(body_string(response).await, "GET|/hello|abc-123|true");
    assert!(!request_store::is_active());
}

#[tokio::test]
async fn without_request_id_no_echo_and_no_request_id_slot() {
    let request = Request::builder()
        .method("POST")
        .uri("/items?page=2")
        .body(Body::empty())
        .unwrap();

    let response = app().oneshot(request).await.unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    assert!(response.headers().get("x-request-id").is_none());
    assert_eq!(body_string(response).await, "POST|/items|none|true");
}

#[tokio::test]
async fn concurrent_requests_keep_their_own_store() {
    let request = |id: &'static str| {
        Request::builder()
            .uri("/hello")
            .header("x-request-id", id)
            .body(Body::empty())
            .unwrap()
    };

    let (first, second) = tokio::join!(
        app().oneshot(request("first")),
        app().oneshot(request("second"))
    );
    let first = first.unwrap();
    let second = second.unwrap();

    assert_eq!(
        first
            .headers()
            .get("x-request-id")
            .unwrap()
            .to_str()
            .unwrap(),
        "first"
    );
    assert_eq!(
        second
            .headers()
            .get("x-request-id")
            .unwrap()
            .to_str()
            .unwrap(),
        "second"
    );
    assert_eq!(body_string(first).await, "GET|/hello|first|true");
    assert_eq!(body_string(second).await, "GET|/hello|second|true");
    assert!(!request_store::is_active());
}

#[tokio::test]
async fn each_request_gets_a_fresh_store() {
    let first = app()
        .oneshot(
            Request::builder()
                .uri("/count")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let first_body = body_string(first).await;

    let second = app()
        .oneshot(
            Request::builder()
                .uri("/count")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let second_body = body_string(second).await;

    // Both requests start from an empty store because each got a new scope.
    assert_eq!(first_body, "1");
    assert_eq!(second_body, "1");
    assert!(!request_store::is_active());
}

#[tokio::test]
async fn invalid_utf8_request_id_is_ignored() {
    let request = Request::builder()
        .uri("/hello")
        .header(
            "x-request-id",
            HeaderValue::from_bytes(b"\xff\xfe").unwrap(),
        )
        .body(Body::empty())
        .unwrap();

    let response = app().oneshot(request).await.unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    assert!(response.headers().get("x-request-id").is_none());
    assert_eq!(body_string(response).await, "GET|/hello|none|true");
}

#[tokio::test]
async fn response_finished_by_handler_still_gets_echo_header() {
    let app: Router = Router::new()
        .route("/done", get(|| async { (StatusCode::CREATED, "made") }))
        .layer(middleware::from_fn(request_store::middleware));

    let request = Request::builder()
        .uri("/done")
        .header("x-request-id", "req-9")
        .body(Body::empty())
        .unwrap();

    let response = app.oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
    assert_eq!(
        response
            .headers()
            .get("x-request-id")
            .unwrap()
            .to_str()
            .unwrap(),
        "req-9"
    );
    assert_eq!(body_string(response).await, "made");
}

#[tokio::test]
async fn request_id_must_be_a_valid_string_to_be_echoed() {
    async fn non_string() -> &'static str {
        assert!(request_store::set("request_id", 42));
        "non-string"
    }

    async fn invalid() -> &'static str {
        assert!(request_store::set("request_id", "bad\nheader"));
        "invalid"
    }

    async fn replaced() -> &'static str {
        assert!(request_store::set("request_id", "handler-id"));
        "replaced"
    }

    async fn own_header() -> axum::response::Response {
        use axum::response::IntoResponse;
        request_store::remove("request_id");
        let mut response = "own".into_response();
        response.headers_mut().insert(
            axum::http::HeaderName::from_static("x-request-id"),
            HeaderValue::from_static("handler-header"),
        );
        response
    }

    let app: Router = Router::new()
        .route("/non-string", get(non_string))
        .route("/invalid", get(invalid))
        .route("/replaced", get(replaced))
        .route("/own", get(own_header))
        .layer(middleware::from_fn(request_store::middleware));

    for path in ["/non-string", "/invalid"] {
        let request = Request::builder()
            .uri(path)
            .header("x-request-id", "incoming")
            .body(Body::empty())
            .unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert!(response.headers().get("x-request-id").is_none(), "{path}");
        let _ = body_string(response).await;
    }

    let request = Request::builder()
        .uri("/replaced")
        .header("x-request-id", "incoming")
        .body(Body::empty())
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    assert_eq!(
        response
            .headers()
            .get("x-request-id")
            .unwrap()
            .to_str()
            .unwrap(),
        "handler-id"
    );
    assert_eq!(body_string(response).await, "replaced");

    let request = Request::builder()
        .uri("/own")
        .header("x-request-id", "incoming")
        .body(Body::empty())
        .unwrap();
    let response = app.oneshot(request).await.unwrap();
    assert_eq!(
        response
            .headers()
            .get("x-request-id")
            .unwrap()
            .to_str()
            .unwrap(),
        "handler-header"
    );
    assert_eq!(body_string(response).await, "own");
}
