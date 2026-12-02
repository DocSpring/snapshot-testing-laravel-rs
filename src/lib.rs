//! Snapshot testing for [Laravel Rust](https://laravel.com/rust) applications: HTML, JSON and text snapshots of
//! responses and values, and (with the `browser` feature) browser screenshots compared with baselines.
//!
//! ```no_run
//! use laravel::testing::prelude::*;
//! use snapshot_testing_laravel::prelude::*;
//!
//! #[laravel::test]
//! async fn the_api_matches_its_snapshot(app: Application) {
//!     app.get("/api/users/1")
//!         .await
//!         .assert_ok()
//!         .assert_matches_snapshot_ignoring("api/users/show", ["$.updated_at"]);
//! }
//! ```
//!
//! # Baselines
//!
//! Snapshots are kept in `tests/__snapshots__/<name>.{html,json,txt}` and committed with your code. The first run
//! writes a missing baseline; later runs compare with it and fail with a diff. To accept changes, run
//! `UPDATE_SNAPSHOTS=1 cargo test`. In CI (`CI` set), a missing baseline fails instead of being written.
//!
//! # VisualCI
//!
//! With `VISUALCI_TOKEN` set, snapshots go to [VisualCI](https://visualci.com) through its `visualci` command-line
//! tool instead, and changes are reviewed there. See the README.

mod name;
mod response;
mod settings;
mod snapshot;
mod visualci;

pub use crate::response::{
    AssertSnapshots, assert_matches_html_snapshot, assert_matches_json_snapshot, assert_matches_snapshot,
};
pub use crate::snapshot::Snapshot;

/// Everything a test needs: `use snapshot_testing_laravel::prelude::*;`.
pub mod prelude {
    pub use crate::{
        AssertSnapshots, Snapshot, assert_matches_html_snapshot, assert_matches_json_snapshot,
        assert_matches_snapshot,
    };
}
