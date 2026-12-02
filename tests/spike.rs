//! Spike: serve a `#[laravel::test]` app on a real port and drive Chrome at it.

use std::net::SocketAddr;
use std::sync::OnceLock;

use chromiumoxide::browser::{Browser, BrowserConfig};
use chromiumoxide::page::ScreenshotParams;
use futures::StreamExt;
use laravel::db;
use laravel::foundation::ApplicationBuilder;
use laravel::testing::prelude::*;
use laravel::view::Html;

fn chrome() -> String {
    std::env::var("CHROME").unwrap_or_else(|_| "/usr/bin/google-chrome".into())
}

fn configure() -> ApplicationBuilder {
    std::fs::create_dir_all(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/storage")).unwrap();
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([
            ("DB_CONNECTION", "sqlite"),
            ("DATABASE_URL", "sqlite://tests/storage/spike.sqlite?mode=rwc"),
        ])
        .refresh_database()
        .with_routing(|routing, _| {
            routing.web(|route| {
                route.get("/", async || -> laravel::Result<Html> {
                    let names = match db::query!("SELECT name FROM people ORDER BY name").select().await {
                        Ok(rows) => rows
                            .iter()
                            .map(|row| row.try_get::<String>("name").unwrap())
                            .collect::<Vec<_>>()
                            .join(", "),
                        Err(error) => format!("query failed: {error}"),
                    };
                    Ok(Html::raw(format!(
                        "<!doctype html><html><body style='margin:0;font:20px sans-serif'><h1 id='people'>People: {names}</h1></body></html>"
                    )))
                });
            });
        })
}

fn create() -> Application {
    configure().create()
}

/// Serve the test's own application on an ephemeral port, on the test's runtime.
async fn serve(app: &Application) -> SocketAddr {
    app.boot().await.expect("boot");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let router = app.clone().into_router();
    tokio::spawn(async move {
        axum::serve(listener, router.into_make_service_with_connect_info::<SocketAddr>())
            .await
            .unwrap();
    });
    address
}

/// One Chrome per test binary, its event loop on a thread of its own, shared by every test's runtime.
fn shared_browser() -> &'static Browser {
    static BROWSER: OnceLock<Browser> = OnceLock::new();
    BROWSER.get_or_init(|| {
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            runtime.block_on(async move {
                let config = BrowserConfig::builder()
                    .chrome_executable(chrome())
                    .no_sandbox()
                    .window_size(1280, 800)
                    .build()
                    .unwrap();
                let (browser, mut handler) = Browser::launch(config).await.expect("launch chrome");
                sender.send(browser).unwrap();
                while let Some(event) = handler.next().await {
                    let _ = event;
                }
            });
        });
        receiver.recv().unwrap()
    })
}

async fn people_on_page(app: &Application, shot: &str) -> String {
    let address = serve(app).await;
    let page = shared_browser().new_page(format!("http://{address}/")).await.expect("new page");
    page.wait_for_navigation().await.unwrap();
    let text = page
        .find_element("#people")
        .await
        .unwrap()
        .inner_text()
        .await
        .unwrap()
        .unwrap_or_default();
    let png = page
        .screenshot(ScreenshotParams::builder().full_page(true).build())
        .await
        .unwrap();
    std::fs::create_dir_all("target/spike").unwrap();
    std::fs::write(format!("target/spike/{shot}.png"), &png).unwrap();
    page.close().await.unwrap();
    text
}

#[laravel::test(app = create)]
async fn the_browser_sees_this_tests_uncommitted_rows(app: Application) {
    app.boot().await.unwrap();
    db::query!("CREATE TABLE IF NOT EXISTS people (name TEXT NOT NULL)").statement().await.unwrap();
    db::query!("INSERT INTO people (name) VALUES ('Taylor')").insert().await.unwrap();

    let text = people_on_page(&app, "taylor").await;
    assert_eq!(text, "People: Taylor");
}

#[laravel::test(app = create)]
async fn another_test_sees_only_its_own_rows(app: Application) {
    app.boot().await.unwrap();
    db::query!("CREATE TABLE IF NOT EXISTS people (name TEXT NOT NULL)").statement().await.unwrap();
    db::query!("INSERT INTO people (name) VALUES ('Abigail')").insert().await.unwrap();

    let text = people_on_page(&app, "abigail").await;
    assert_eq!(text, "People: Abigail");
}

#[laravel::test(app = create)]
async fn the_test_client_and_the_browser_agree(app: Application) {
    app.boot().await.unwrap();
    db::query!("CREATE TABLE IF NOT EXISTS people (name TEXT NOT NULL)").statement().await.unwrap();
    db::query!("INSERT INTO people (name) VALUES ('Jess')").insert().await.unwrap();

    app.get("/").await.assert_ok().assert_see("People: Jess");
    assert_eq!(people_on_page(&app, "jess").await, "People: Jess");
}
