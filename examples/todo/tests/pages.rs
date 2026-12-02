//! Snapshot tests: the HTML page and the JSON API, compared with `tests/__snapshots__`.
//!
//! Run `UPDATE_SNAPSHOTS=1 cargo test` after a change you meant, and commit the new snapshots with it.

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
async fn the_todo_list_page(app: Application) -> laravel::Result<()> {
    app.boot().await?;
    seed().await?;

    app.get("/").await.assert_ok().assert_matches_html_snapshot("todos/index");
    app.get("/?show=open").await.assert_ok().assert_matches_html_snapshot("todos/open");
    Ok(())
}

#[laravel::test(app = app::testing::create)]
async fn the_todos_api(app: Application) -> laravel::Result<()> {
    app.boot().await?;
    seed().await?;

    // The timestamps change on every run, so they're left out of the comparison.
    app.get("/api/todos").await.assert_ok().assert_matches_snapshot_ignoring("api/todos", ["$[*].created_at"]);
    Ok(())
}
