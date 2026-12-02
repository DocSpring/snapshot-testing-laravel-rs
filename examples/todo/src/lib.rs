//! A small to-do list: a web page, a JSON API and a database table, tested with snapshot-testing-laravel in
//! `tests/`.

mod app;
pub mod models;
pub mod routes;
pub mod testing;

pub use app::configure;
