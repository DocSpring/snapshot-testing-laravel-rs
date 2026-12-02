use laravel::prelude::*;

use crate::models::Todo;

/// Served under `/api`.
pub fn routes(route: &mut Router) {
    route.get("/todos", async || -> laravel::Result<Json<Vec<Todo>>> { Ok(Json(Todo::all().await?)) });
}
