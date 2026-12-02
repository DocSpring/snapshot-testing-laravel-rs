//! The application for tests: the same configuration, a SQLite database of its own for each test.

use laravel::Application;
use laravel::foundation::ApplicationBuilder;

pub fn create() -> Application {
    configure().create()
}

pub fn configure() -> ApplicationBuilder {
    let _ = std::fs::create_dir_all(concat!(env!("CARGO_MANIFEST_DIR"), "/storage/app"));
    crate::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([("DB_CONNECTION", "sqlite"), ("DATABASE_URL", "sqlite://storage/app/testing.sqlite?mode=rwc")])
        .refresh_database()
}
