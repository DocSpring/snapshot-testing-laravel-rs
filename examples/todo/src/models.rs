//! The to-do table.

use laravel::db;
use serde::Serialize;

/// One to-do.
#[derive(Clone, Debug, Serialize)]
pub struct Todo {
    pub id: i64,
    pub title: String,
    pub done: bool,
    pub created_at: String,
}

impl Todo {
    /// Every to-do, oldest first.
    pub async fn all() -> laravel::Result<Vec<Self>> {
        let rows = db::query!("SELECT id, title, done, created_at FROM todos ORDER BY id").select().await?;
        let mut todos = Vec::with_capacity(rows.len());
        for row in &rows {
            todos.push(Self {
                id: row.try_get("id")?,
                title: row.try_get("title")?,
                done: row.try_get::<i64>("done")? != 0,
                created_at: row.try_get("created_at")?,
            });
        }
        Ok(todos)
    }

    /// Add a to-do.
    pub async fn create(title: &str, done: bool) -> laravel::Result<()> {
        let done = i64::from(done);
        db::query!(
            "INSERT INTO todos (title, done, created_at, updated_at) \
             VALUES ({title}, {done}, CURRENT_TIMESTAMP, CURRENT_TIMESTAMP)"
        )
        .insert()
        .await?;
        Ok(())
    }
}
