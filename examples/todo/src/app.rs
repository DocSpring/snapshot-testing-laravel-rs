use laravel::Application;
use laravel::foundation::ApplicationBuilder;

use crate::routes;

/// The application, as it's served and as it's tested.
pub fn configure() -> ApplicationBuilder {
    Application::configure().with_migrations(laravel::db::migrations!("database/migrations")).with_routing(
        |routing, _| {
            routing.web(routes::web::routes).api(routes::api::routes);
        },
    )
}
