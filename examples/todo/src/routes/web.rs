use std::fmt::Write as _;

use laravel::prelude::*;
use laravel::view::Html;

use crate::models::Todo;

pub fn routes(route: &mut Router) {
    route.get("/", index);
}

#[laravel::query]
pub struct Filter {
    show: Option<String>,
}

async fn index(Query(filter): Query<Filter>) -> laravel::Result<Html> {
    let todos = Todo::all().await?;
    let done = todos.iter().filter(|todo| todo.done).count();
    let percent = if todos.is_empty() { 0 } else { done * 100 / todos.len() };
    let open_only = filter.show.as_deref() == Some("open");

    let mut items = String::new();
    for todo in todos.iter().filter(|todo| !(open_only && todo.done)) {
        let class = if todo.done { "done" } else { "open" };
        let _ = write!(items, r#"<li class="{class}">{}</li>"#, escape(&todo.title));
    }
    let link = if open_only { r#"<a href="/">Show all</a>"# } else { r#"<a href="/?show=open">Open only</a>"# };
    Ok(Html::raw(format!(
        r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Todos</title>
<style>
  body {{ margin: 0; padding: 24px; font-family: sans-serif; background: #f8fafc; color: #0f172a; }}
  @media (prefers-color-scheme: dark) {{ body {{ background: #0f172a; color: #f8fafc; }} }}
  .progress {{ width: 320px; height: 12px; border-radius: 6px; background: #e2e8f0; overflow: hidden; }}
  .progress div {{ height: 100%; background: #16a34a; transition: width 1s; }}
  li.done {{ text-decoration: line-through; color: #64748b; }}
</style>
</head>
<body>
<h1>Todos</h1>
<div class="progress" title="{percent}% done"><div style="width: {percent}%"></div></div>
<p>{done} of {total} done</p>
<ul>{items}</ul>
{link}
</body>
</html>"#,
        total = todos.len(),
    )))
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}
