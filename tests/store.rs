use std::collections::BTreeMap;
use std::sync::Arc;

use serde_json::json;
use tokio::sync::Barrier;

#[tokio::test]
async fn outside_scope_operations_are_noops() {
    assert!(!request_store::is_active());
    assert!(!request_store::set("k", "v"));
    assert_eq!(request_store::get("k"), None);
    assert_eq!(request_store::get_str("k"), None);
    assert_eq!(request_store::remove("k"), None);
    assert!(!request_store::contains("k"));
    assert!(!request_store::clear());
    assert_eq!(request_store::snapshot(), None);
}

#[tokio::test]
async fn scoped_values_and_lifecycle() {
    let result = request_store::scope(async {
        assert!(request_store::is_active());
        assert!(request_store::snapshot().unwrap().is_empty());
        assert_eq!(request_store::get("user"), None);
        assert_eq!(request_store::get_str("user"), None);
        assert!(!request_store::contains("user"));

        assert!(request_store::set("user", "alice"));
        assert_eq!(request_store::get("user"), Some(json!("alice")));
        assert_eq!(request_store::get_str("user").as_deref(), Some("alice"));
        assert!(request_store::contains("user"));

        assert!(request_store::set("visits", 3));
        assert_eq!(request_store::get("visits"), Some(json!(3)));
        // get_str only returns JSON strings.
        assert_eq!(request_store::get_str("visits"), None);

        assert!(request_store::set("admin", true));
        assert_eq!(request_store::get("admin"), Some(json!(true)));
        assert_eq!(request_store::get_str("admin"), None);

        assert_eq!(request_store::get("missing"), None);
        assert_eq!(request_store::get_str("missing"), None);
        assert_eq!(request_store::remove("missing"), None);
        assert!(!request_store::contains("missing"));

        let mut expected = BTreeMap::new();
        expected.insert("admin".to_owned(), json!(true));
        expected.insert("user".to_owned(), json!("alice"));
        expected.insert("visits".to_owned(), json!(3));
        assert_eq!(request_store::snapshot(), Some(expected));

        assert_eq!(request_store::remove("visits"), Some(json!(3)));
        assert_eq!(request_store::remove("visits"), None);
        assert!(!request_store::contains("visits"));
        assert_eq!(request_store::get("visits"), None);

        // A snapshot is a copy: mutating it does not touch the store.
        let mut snap = request_store::snapshot().unwrap();
        snap.insert("user".to_owned(), json!("mallory"));
        assert_eq!(request_store::get_str("user").as_deref(), Some("alice"));

        assert!(request_store::clear());
        assert!(request_store::is_active());
        assert!(request_store::snapshot().unwrap().is_empty());
        assert!(!request_store::contains("user"));
        assert_eq!(request_store::get("user"), None);

        assert!(request_store::set("after_clear", "yes"));
        request_store::get("after_clear")
    })
    .await;

    assert_eq!(result, Some(json!("yes")));
    assert!(!request_store::is_active());
    assert_eq!(request_store::get("after_clear"), None);
    assert_eq!(request_store::snapshot(), None);
}

#[tokio::test]
async fn replacement_key_types_and_json_values() {
    request_store::scope(async {
        // String keys and values are accepted through Into.
        assert!(request_store::set(String::from("key"), String::from("v1")));
        assert_eq!(request_store::get_str("key").as_deref(), Some("v1"));

        // Storing the same key again replaces the old value.
        assert!(request_store::set("key", "v2"));
        assert_eq!(request_store::get_str("key").as_deref(), Some("v2"));

        // Any JSON value fits; non-strings are not visible through get_str.
        assert!(request_store::set("float", 1.5_f64));
        assert!(request_store::set("null", serde_json::Value::Null));
        assert!(request_store::set("list", json!([1, 2, 3])));
        assert!(request_store::set("object", json!({"a": {"b": true}})));
        assert!(request_store::set("empty", ""));

        assert_eq!(request_store::get("float"), Some(json!(1.5)));
        assert_eq!(request_store::get("null"), Some(json!(null)));
        assert_eq!(request_store::get("list"), Some(json!([1, 2, 3])));
        assert_eq!(
            request_store::get("object"),
            Some(json!({"a": {"b": true}}))
        );
        assert_eq!(request_store::get_str("float"), None);
        assert_eq!(request_store::get_str("list"), None);
        assert_eq!(request_store::get_str("object"), None);
        assert_eq!(request_store::get_str("empty").as_deref(), Some(""));

        // contains finds keys whose value is null or empty too.
        assert!(request_store::contains("null"));
        assert!(request_store::contains("empty"));

        // Snapshots are ordered by key.
        let keys: Vec<String> = request_store::snapshot().unwrap().into_keys().collect();
        assert_eq!(
            keys,
            vec!["empty", "float", "key", "list", "null", "object"]
        );
    })
    .await;
}

#[tokio::test]
async fn values_are_dropped_after_scope() {
    let inside = request_store::scope(async {
        request_store::set("x", 1);
        request_store::get("x")
    })
    .await;

    assert_eq!(inside, Some(json!(1)));
    assert!(!request_store::is_active());
    assert_eq!(request_store::get("x"), None);
    assert!(!request_store::contains("x"));
    assert_eq!(request_store::snapshot(), None);
}

#[tokio::test]
async fn nested_scopes_shadow_and_restore() {
    request_store::scope(async {
        request_store::set("scope", "outer");
        request_store::set("only_outer", true);

        let inner = request_store::scope(async {
            assert!(request_store::is_active());
            // The inner scope starts empty.
            assert_eq!(request_store::get("scope"), None);
            assert_eq!(request_store::get("only_outer"), None);

            request_store::set("scope", "inner");
            request_store::set("only_inner", 7);
            assert_eq!(request_store::get_str("scope").as_deref(), Some("inner"));
            request_store::snapshot().unwrap()
        })
        .await;

        assert_eq!(inner.len(), 2);
        assert_eq!(inner.get("scope"), Some(&json!("inner")));
        assert_eq!(inner.get("only_inner"), Some(&json!(7)));

        // The outer store is restored intact.
        assert_eq!(request_store::get_str("scope").as_deref(), Some("outer"));
        assert_eq!(request_store::get("only_outer"), Some(json!(true)));
        assert_eq!(request_store::get("only_inner"), None);

        // A third level still restores level two afterwards.
        request_store::scope(async {
            request_store::set("scope", "third");
        })
        .await;
        assert_eq!(request_store::get_str("scope").as_deref(), Some("outer"));

        // Changes in the outer scope after the inner scope ends are kept.
        request_store::set("late", "value");
        assert_eq!(request_store::get_str("late").as_deref(), Some("value"));
    })
    .await;

    assert!(!request_store::is_active());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_scopes_are_isolated() {
    let barrier = Arc::new(Barrier::new(2));

    let first = {
        let barrier = Arc::clone(&barrier);
        request_store::scope(async move {
            request_store::set("who", "a");
            request_store::set("only_a", 1);
            barrier.wait().await;
            (
                request_store::get_str("who"),
                request_store::get("only_b"),
                request_store::snapshot().unwrap().len(),
            )
        })
    };
    let second = {
        let barrier = Arc::clone(&barrier);
        request_store::scope(async move {
            request_store::set("who", "b");
            request_store::set("only_b", 2);
            barrier.wait().await;
            (
                request_store::get_str("who"),
                request_store::get("only_a"),
                request_store::snapshot().unwrap().len(),
            )
        })
    };

    let (a, b) = tokio::join!(first, second);
    assert_eq!(a, (Some("a".to_owned()), None, 2));
    assert_eq!(b, (Some("b".to_owned()), None, 2));
    assert!(!request_store::is_active());
}

#[tokio::test]
async fn joined_scopes_on_one_task_are_isolated() {
    // Even when both futures run on the same task (join! without spawn), each
    // scope sees only its own store.
    let (a, b) = tokio::join!(
        request_store::scope(async {
            request_store::set("value", 1);
            tokio::task::yield_now().await;
            (request_store::get("value"), request_store::is_active())
        }),
        request_store::scope(async {
            request_store::set("value", 2);
            tokio::task::yield_now().await;
            (request_store::get("value"), request_store::is_active())
        })
    );

    assert_eq!(a, (Some(json!(1)), true));
    assert_eq!(b, (Some(json!(2)), true));
    assert!(!request_store::is_active());
}

#[tokio::test]
async fn spawned_tasks_do_not_inherit_the_store() {
    request_store::scope(async {
        request_store::set("parent", "yes");

        let (active, value) =
            tokio::spawn(async { (request_store::is_active(), request_store::get("parent")) })
                .await
                .unwrap();

        assert!(!active);
        assert_eq!(value, None);

        // The parent store is untouched.
        assert_eq!(request_store::get_str("parent").as_deref(), Some("yes"));
    })
    .await;
}
