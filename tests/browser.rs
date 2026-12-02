//! Browser tests against a real Laravel Rust application, in headless Chrome.
//!
//! The screenshots here show coloured boxes only: text is drawn with each machine's fonts, so a baseline with text
//! would only match the machine it was made on. Text is checked with `assert_see` instead.

use laravel::db;
use laravel::foundation::ApplicationBuilder;
use laravel::prelude::*;
use laravel::testing::prelude::*;
use laravel::view::Html;
use snapshot_testing_laravel::prelude::*;

fn configure() -> ApplicationBuilder {
    std::fs::create_dir_all(concat!(env!("CARGO_MANIFEST_DIR"), "/target/test-db")).unwrap();
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([
            ("DB_CONNECTION", "sqlite"),
            ("DATABASE_URL", "sqlite://target/test-db/browser.sqlite?mode=rwc"),
        ])
        .refresh_database()
        .with_routing(|routing, _| {
            routing.web(|route| {
                route.get("/", async || -> laravel::Result<Html> {
                    let rows = db::query!("SELECT name FROM people ORDER BY name").select().await?;
                    let names: Vec<String> = rows.iter().map(|row| row.try_get("name")).collect::<Result<_, _>>()?;
                    Ok(page(&format!(
                        r#"<p id="people">People: {}</p><a href="/about">About</a>"#,
                        names.join(", ")
                    )))
                });
                route.get("/about", async || page("<h1>About us</h1>"));
                route.get("/search", async |Query(query): Query<SearchQuery>| {
                    let results = query.q.map(|q| format!("<p>Results for {q}</p>")).unwrap_or_default();
                    page(&format!(
                        r#"<form method="get" action="/search"><input name="q"><button type="submit">Search</button></form>{results}"#
                    ))
                });
                route.get("/boxes", async |Query(query): Query<BoxesQuery>| {
                    let accent = query.accent.unwrap_or_else(|| "#e11d48".into());
                    page(&format!(
                        r#"<style>
                            body {{ margin: 0; background: #fff; }}
                            @media (prefers-color-scheme: dark) {{ body {{ background: #111827; }} }}
                            .row {{ display: flex; gap: 16px; padding: 16px; }}
                            .box {{ width: 120px; height: 80px; background: #2563eb; }}
                            #card {{ width: 200px; height: 120px; background: {accent}; animation: spin 1s infinite; }}
                            @keyframes spin {{ to {{ transform: rotate(360deg); }} }}
                        </style>
                        <div class="row"><div class="box"></div><div class="box"></div></div>
                        <div class="row"><div id="card"></div></div>"#
                    ))
                });
            });
        })
}

#[laravel::query]
struct SearchQuery {
    q: Option<String>,
}

#[laravel::query]
struct BoxesQuery {
    accent: Option<String>,
}

fn page(body: &str) -> Html {
    Html::raw(format!("<!doctype html><html><head><meta charset=utf-8></head><body>{body}</body></html>"))
}

fn create() -> Application {
    configure().create()
}

async fn seed(name: &str) -> laravel::Result<()> {
    db::query!("CREATE TABLE IF NOT EXISTS people (name TEXT NOT NULL)").statement().await?;
    db::query!("INSERT INTO people (name) VALUES ({name})").insert().await?;
    Ok(())
}

#[laravel::test(app = create)]
async fn the_browser_sees_this_tests_uncommitted_rows(app: Application) -> laravel::Result<()> {
    app.boot().await?;
    seed("Taylor").await?;

    let browser = app.browse().await?;
    browser.visit("/").await?.assert_see("People: Taylor").await?.assert_dont_see("Abigail").await?;
    Ok(())
}

#[laravel::test(app = create)]
async fn another_test_sees_only_its_own_rows(app: Application) -> laravel::Result<()> {
    app.boot().await?;
    seed("Abigail").await?;

    let browser = app.browse().await?;
    browser.visit("/").await?.assert_see("People: Abigail").await?.assert_dont_see("Taylor").await?;
    // The test client and the browser see the same application.
    app.get("/").await.assert_see("People: Abigail");
    Ok(())
}

#[laravel::test(app = create)]
async fn links_forms_and_buttons_work(app: Application) -> laravel::Result<()> {
    app.boot().await?;
    seed("Jess").await?;

    let browser = app.browse().await?;
    browser.visit("/").await?.click_link("About").await?;
    browser.assert_path_is("/about").await?.assert_see("About us").await?;

    browser.visit("/search").await?.type_into("q", "rust").await?.press("Search").await?;
    browser.wait_for_text("Results for rust").await?.assert_path_is("/search?q=rust").await?;
    assert_eq!(browser.text("p").await?, "Results for rust");
    Ok(())
}

#[laravel::test(app = create)]
async fn pages_and_elements_match_their_screenshots(app: Application) -> laravel::Result<()> {
    let browser = app.browse().await?;
    browser.visit("/boxes").await?;
    // The card spins forever; screenshots freeze animations, so it's the same on every run.
    browser.assert_screenshot("boxes/desktop").await?;
    browser.element("#card").await?.assert_screenshot("boxes/card").await?;

    browser.resize(390, 844).await?.assert_screenshot("boxes/mobile").await?;
    browser.finish()?;
    Ok(())
}

#[laravel::test(app = create)]
async fn dark_mode_has_its_own_screenshot(app: Application) -> laravel::Result<()> {
    let browser = app.browse_with(BrowserOptions::new().viewport(600, 400).dark_mode()).await?;
    browser.visit("/boxes").await?.assert_screenshot("boxes/dark").await?;
    browser.finish()?;
    Ok(())
}

#[laravel::test(app = create)]
async fn a_changed_screenshot_is_reported_with_every_other_change(app: Application) -> laravel::Result<()> {
    if std::env::var_os("UPDATE_SNAPSHOTS").is_some() {
        return Ok(()); // update mode accepts every change, so there's nothing to report
    }
    let browser = app.browse_with(BrowserOptions::new().viewport(400, 300)).await?;
    // Its own baselines, written (or matched) first, so the order tests run in doesn't matter.
    browser.visit("/boxes").await?.assert_screenshot("failures/page").await?;
    browser.element("#card").await?.assert_screenshot("failures/card").await?;
    browser.finish()?;

    // A green card instead of a red one: both screenshots change, and both are reported at once.
    browser.visit("/boxes?accent=%2316a34a").await?.assert_screenshot("failures/page").await?;
    browser.element("#card").await?.assert_screenshot("failures/card").await?;
    let error = browser.finish().expect_err("both screenshots changed").to_string();
    assert!(error.contains("screenshot `failures/page`"), "{error}");
    assert!(error.contains("screenshot `failures/card`"), "{error}");
    assert!(error.contains("UPDATE_SNAPSHOTS=1"), "{error}");
    Ok(())
}
