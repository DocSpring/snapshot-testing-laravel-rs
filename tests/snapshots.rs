//! Snapshot assertions against a real Laravel Rust application. The baselines are in `tests/__snapshots__`.

use laravel::foundation::ApplicationBuilder;
use laravel::prelude::*;
use laravel::testing::prelude::*;
use laravel::view::Html;
use snapshot_testing_laravel::prelude::*;

fn configure() -> ApplicationBuilder {
    Application::configure().for_testing(env!("CARGO_MANIFEST_DIR")).with_routing(|routing, _| {
        routing.web(|route| {
            route.get("/posts", async || {
                Html::raw(format!(
                    r#"<!doctype html><html><head><meta name="csrf-token" content="{}"><script type="module" src="/build/assets/app-{}.js"></script></head>
                    <body><h1 class="title" id="posts">Posts</h1><ul><li>First post</li><li>Second post</li></ul></body></html>"#,
                    random_token(),
                    &random_token()[..8],
                ))
            });
            route.get("/api/users/1", async || {
                Json(json!({
                    "id": 1,
                    "name": "Taylor",
                    "roles": ["admin", "author"],
                    "updated_at": laravel::now().to_string(),
                }))
            });
            route.get("/robots.txt", async || "User-agent: *\nDisallow: /admin\n");
        });
    })
}

fn create() -> Application {
    configure().create()
}

/// A different value on every request, like a CSRF token.
fn random_token() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    format!("{nanos:x}{:x}", std::process::id())
}

#[laravel::test(app = create)]
async fn html_pages_match_their_snapshot(app: Application) {
    app.get("/posts").await.assert_ok().assert_matches_snapshot("posts/index");
}

#[laravel::test(app = create)]
async fn json_responses_match_their_snapshot_ignoring_timestamps(app: Application) {
    app.get("/api/users/1").await.assert_ok().assert_matches_snapshot_ignoring("api/users/show", ["$.updated_at"]);
}

#[laravel::test(app = create)]
async fn text_responses_match_their_snapshot(app: Application) {
    app.get("/robots.txt").await.assert_ok().assert_matches_text_snapshot("robots");
}

#[laravel::test]
fn values_match_their_snapshot() {
    assert_matches_json_snapshot("values/invoice", &json!({"total": 12_000, "lines": [{"sku": "A1", "qty": 2}]}));
    assert_matches_snapshot("values/greeting", "Hello, Taylor!\n");
}

#[laravel::test(app = create)]
async fn a_changed_response_fails_with_a_diff(app: Application) {
    if std::env::var_os("UPDATE_SNAPSHOTS").is_some() {
        return; // update mode accepts every change, so there's nothing to fail
    }
    let response = app.get("/api/users/1").await;
    // Its own baseline, written (or matched) first, so the order tests run in doesn't matter.
    response.assert_matches_snapshot_ignoring("failures/users-show", ["$.updated_at"]);

    // The same user, renamed.
    let mut renamed = response.json();
    renamed["name"] = json!("Abigail");
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        Snapshot::named("failures/users-show").ignoring(["$.updated_at"]).assert_json(&renamed);
    }));
    let message = *result.expect_err("the snapshot should differ").downcast::<String>().unwrap();
    assert!(message.contains("snapshot `failures/users-show` changed"), "{message}");
    assert!(message.contains("name: \"Taylor\" → \"Abigail\""), "{message}");
}
