//! Browser tests: headless Chrome against the test's own application and database, with screenshots compared with
//! `tests/__screenshots__`.
//!
//! Text is drawn with the machine's fonts, so make screenshot baselines on the platform CI runs (or let VisualCI keep
//! them). The progress bar screenshots have no text, so they match anywhere.

use app::models::Todo;
use laravel::testing::prelude::*;
use snapshot_testing_laravel::prelude::*;

async fn seed() -> laravel::Result<()> {
    Todo::create("Write the migration", true).await?;
    Todo::create("Add the API", true).await?;
    Todo::create("Ship it", false).await?;
    Ok(())
}

#[laravel::test(app = app::testing::create)]
async fn the_filter_link_hides_finished_todos(app: Application) -> laravel::Result<()> {
    app.boot().await?;
    seed().await?;

    let browser = app.browse().await?;
    browser.visit("/").await?.assert_see("2 of 3 done").await?.assert_see("Add the API").await?;
    browser.click_link("Open only").await?;
    browser.assert_path_is("/?show=open").await?.assert_see("Ship it").await?.assert_dont_see("Add the API").await?;
    Ok(())
}

#[laravel::test(app = app::testing::create)]
async fn the_progress_bar(app: Application) -> laravel::Result<()> {
    app.boot().await?;
    seed().await?;

    // An element's screenshot is just that element: here a bar with no text, so it matches on any machine.
    let browser = app.browse().await?;
    browser.visit("/").await?.element(".progress").await?.assert_screenshot("todos/progress").await?;

    let dark = app.browse_with(BrowserOptions::new().dark_mode()).await?;
    dark.visit("/").await?.element(".progress").await?.assert_screenshot("todos/progress-dark").await?;
    Ok(())
}
