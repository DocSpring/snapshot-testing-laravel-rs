//! Snapshot assertions on Laravel's `TestResponse`, and as plain functions.

use laravel::testing::TestResponse;
use serde::Serialize;
use snapshot_diff::Format;

use crate::Snapshot;

/// Snapshot assertions for [`TestResponse`], chained like Laravel's own assertions.
///
/// ```no_run
/// use laravel::testing::prelude::*;
/// use snapshot_testing_laravel::prelude::*;
///
/// #[laravel::test]
/// async fn the_posts_page_matches_its_snapshot(app: Application) {
///     app.get("/posts").await.assert_ok().assert_matches_snapshot("posts/index");
/// }
/// ```
pub trait AssertSnapshots {
    /// Assert that the body matches the snapshot, compared as HTML, JSON or text according to the response's
    /// `Content-Type`.
    ///
    /// # Panics
    ///
    /// When the body differs from the baseline.
    #[track_caller]
    fn assert_matches_snapshot(&self, name: &str) -> &Self;

    /// Like [`assert_matches_snapshot`](Self::assert_matches_snapshot), ignoring values that change on every run:
    /// JSON paths (rules starting with `$`) and regular expressions. See [`Snapshot::ignoring`].
    ///
    /// # Panics
    ///
    /// When the body differs from the baseline.
    #[track_caller]
    fn assert_matches_snapshot_ignoring<I, S>(&self, name: &str, rules: I) -> &Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>;

    /// Assert that the body, as HTML, matches the snapshot, whatever the `Content-Type`.
    ///
    /// # Panics
    ///
    /// When the body differs from the baseline.
    #[track_caller]
    fn assert_matches_html_snapshot(&self, name: &str) -> &Self;

    /// Assert that the body, as JSON, matches the snapshot, whatever the `Content-Type`.
    ///
    /// # Panics
    ///
    /// When the body differs from the baseline.
    #[track_caller]
    fn assert_matches_json_snapshot(&self, name: &str) -> &Self;

    /// Assert that the body, as plain text, matches the snapshot, whatever the `Content-Type`.
    ///
    /// # Panics
    ///
    /// When the body differs from the baseline.
    #[track_caller]
    fn assert_matches_text_snapshot(&self, name: &str) -> &Self;
}

impl AssertSnapshots for TestResponse {
    #[track_caller]
    fn assert_matches_snapshot(&self, name: &str) -> &Self {
        check_response(&Snapshot::named(name), self, None);
        self
    }

    #[track_caller]
    fn assert_matches_snapshot_ignoring<I, S>(&self, name: &str, rules: I) -> &Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        check_response(&Snapshot::named(name).ignoring(rules), self, None);
        self
    }

    #[track_caller]
    fn assert_matches_html_snapshot(&self, name: &str) -> &Self {
        check_response(&Snapshot::named(name), self, Some(Format::Html));
        self
    }

    #[track_caller]
    fn assert_matches_json_snapshot(&self, name: &str) -> &Self {
        check_response(&Snapshot::named(name), self, Some(Format::Json));
        self
    }

    #[track_caller]
    fn assert_matches_text_snapshot(&self, name: &str) -> &Self {
        check_response(&Snapshot::named(name), self, Some(Format::Text));
        self
    }
}

impl Snapshot {
    /// Assert that a response's body matches the snapshot, compared by its `Content-Type`.
    ///
    /// # Panics
    ///
    /// When the body differs from the baseline.
    #[track_caller]
    pub fn assert_response(&self, response: &TestResponse) {
        check_response(self, response, None);
    }
}

#[track_caller]
fn check_response(snapshot: &Snapshot, response: &TestResponse, format: Option<Format>) {
    let format = format.unwrap_or_else(|| Format::detect(None, response.header("content-type"), None));
    let body = response.text();
    match format {
        Format::Html => snapshot.assert_html(&body),
        Format::Json => snapshot.assert_json_str(&body),
        Format::Text => snapshot.assert_text(&body),
    }
}

/// Assert that text matches the snapshot named `name`.
///
/// # Panics
///
/// When the text differs from the baseline.
#[track_caller]
pub fn assert_matches_snapshot(name: &str, text: &str) {
    Snapshot::named(name).assert_text(text);
}

/// Assert that HTML matches the snapshot named `name`. Attribute order, whitespace between tags, CSRF tokens and
/// Vite's asset hashes don't count.
///
/// # Panics
///
/// When the HTML differs from the baseline.
#[track_caller]
pub fn assert_matches_html_snapshot(name: &str, html: &str) {
    Snapshot::named(name).assert_html(html);
}

/// Assert that a value, as JSON, matches the snapshot named `name`. Key order and formatting don't count.
///
/// # Panics
///
/// When the JSON differs from the baseline.
#[track_caller]
pub fn assert_matches_json_snapshot<T: Serialize + ?Sized>(name: &str, value: &T) {
    Snapshot::named(name).assert_json(value);
}
