//! HTML, JSON and text snapshots.

use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;
use serde::Serialize;
use snapshot_diff::{CompiledRules, Format, IGNORED, IgnoreRules};

use crate::settings::Settings;
use crate::visualci::{self, Entry, VisualCi};

/// A named snapshot, and how to compare it.
///
/// Most tests use the shorthands: [`assert_matches_snapshot`](crate::AssertSnapshots::assert_matches_snapshot) on a
/// `TestResponse`, or the [`assert_matches_json_snapshot`](crate::assert_matches_json_snapshot) family of functions.
/// Build a `Snapshot` yourself to ignore values that change on every run:
///
/// ```no_run
/// use snapshot_testing_laravel::Snapshot;
///
/// # let response_json = serde_json::json!({});
/// Snapshot::named("api/users/show")
///     .ignoring(["$.updated_at", "$.posts[*].id", r"req_[0-9a-f]{16}"])
///     .assert_json(&response_json);
/// ```
///
/// Each check either compares with the baseline file in `tests/__snapshots__`, writes it when it's missing (outside
/// CI) or when `UPDATE_SNAPSHOTS` is set, or, when `VISUALCI_TOKEN` is set, sends the snapshot to VisualCI.
#[derive(Clone, Debug)]
#[must_use = "a snapshot does nothing until one of its `assert_` methods is called"]
pub struct Snapshot {
    name: String,
    ignore: IgnoreRules,
}

impl Snapshot {
    /// A snapshot with a stable, slash-separated name, such as `posts/index` or `emails/welcome/html`.
    ///
    /// The name is the baseline's path under `tests/__snapshots__`, so never put a counter or a timestamp in it.
    pub fn named(name: impl Into<String>) -> Self {
        Self { name: name.into(), ignore: IgnoreRules::default() }
    }

    /// Ignore values that change on every run. Rules starting with `$` are JSON paths (`$.generated_at`,
    /// `$.items[*].id`, `$..request_id`); any other rule is a regular expression matched against the normalized
    /// text. Matches are replaced with `[ignored]` before comparing, and in the stored baseline.
    pub fn ignoring<I, S>(mut self, rules: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        for rule in rules {
            let rule = rule.as_ref();
            if rule.starts_with('$') {
                self.ignore.json_paths.push(rule.to_owned());
            } else {
                self.ignore.text_patterns.push(rule.to_owned());
            }
        }
        self
    }

    /// Assert that plain text matches the snapshot.
    ///
    /// # Panics
    ///
    /// When the text differs from the baseline, or the name or an ignore rule isn't valid.
    #[track_caller]
    pub fn assert_text(&self, text: &str) {
        self.check(Format::Text, text);
    }

    /// Assert that HTML matches the snapshot. Attribute order and whitespace between tags don't count, and CSRF
    /// tokens and Vite's hashed asset names are ignored.
    ///
    /// # Panics
    ///
    /// When the HTML differs from the baseline, or the name or an ignore rule isn't valid.
    #[track_caller]
    pub fn assert_html(&self, html: &str) {
        self.check(Format::Html, &redact_laravel_html(html));
    }

    /// Assert that a value, serialized as JSON, matches the snapshot. Key order and formatting don't count.
    ///
    /// # Panics
    ///
    /// When the JSON differs from the baseline, the value can't be serialized, or the name or an ignore rule isn't
    /// valid.
    #[track_caller]
    pub fn assert_json<T: Serialize + ?Sized>(&self, value: &T) {
        let json = serde_json::to_string(value)
            .unwrap_or_else(|error| panic!("snapshot `{}`: the value can't be serialized as JSON: {error}", self.name));
        self.check(Format::Json, &json);
    }

    /// Assert that a JSON string matches the snapshot. Key order and formatting don't count.
    ///
    /// # Panics
    ///
    /// When the JSON differs from the baseline, or the name or an ignore rule isn't valid. Text that isn't valid JSON
    /// is compared as plain text.
    #[track_caller]
    pub fn assert_json_str(&self, json: &str) {
        self.check(Format::Json, json);
    }

    #[track_caller]
    pub(crate) fn check(&self, format: Format, raw: &str) {
        if let Err(message) = self.verify(Settings::get(), format, raw) {
            panic!("{message}");
        }
    }

    /// Compare, write or send the snapshot. `Err` is the failure message.
    pub(crate) fn verify(&self, settings: &Settings, format: Format, raw: &str) -> Result<(), String> {
        crate::name::validate(&self.name)?;
        let rules = self.ignore.compile().map_err(|e| format!("snapshot `{}`: {e}", self.name))?;
        if settings.visualci {
            return self.send(settings, format, raw);
        }
        compare_with_baseline(settings, &self.name, format, raw, &rules)
    }

    fn send(&self, settings: &Settings, format: Format, raw: &str) -> Result<(), String> {
        let client = VisualCi::get(&settings.artifacts);
        let path = client.stage(&format!("snapshot.{}", extension(format)), raw.as_bytes())?;
        let entry = Entry {
            name: self.name.clone(),
            path,
            platform: String::new(),
            threshold: None,
            format: Some(format.as_str()),
            ignore: (!self.ignore.is_empty()).then(|| self.ignore.clone()),
        };
        let changed = client.send("", &[entry])?;
        if changed.is_empty() { Ok(()) } else { Err(visualci::changed_message(&changed)) }
    }
}

/// A baseline's file extension.
fn extension(format: Format) -> &'static str {
    match format {
        Format::Text => "txt",
        Format::Json => "json",
        Format::Html => "html",
    }
}

/// The baseline file for a snapshot.
pub(crate) fn baseline_path(settings: &Settings, name: &str, format: Format) -> PathBuf {
    settings.snapshots_dir().join(format!("{name}.{}", extension(format)))
}

fn compare_with_baseline(
    settings: &Settings,
    name: &str,
    format: Format,
    raw: &str,
    rules: &CompiledRules,
) -> Result<(), String> {
    let path = baseline_path(settings, name, format);
    let head = snapshot_diff::normalize(format, raw, rules);
    let stored = match std::fs::read_to_string(&path) {
        Ok(stored) => stored,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            if settings.ci && !settings.update {
                return Err(format!(
                    "snapshot `{name}` has no baseline at {}.\n\nCI doesn't create baselines, so a missing file can't \
                     pass by accident. Run the test locally (or with UPDATE_SNAPSHOTS=1) and commit the file.",
                    relative(settings, &path)
                ));
            }
            write(&path, &head.text)?;
            eprintln!("snapshot `{name}`: wrote a new baseline to {}", relative(settings, &path));
            return Ok(());
        }
        Err(error) => return Err(format!("reading {}: {error}", path.display())),
    };
    let base = snapshot_diff::normalize(format, &stored, rules);
    if base.text == head.text {
        return Ok(());
    }
    if settings.update {
        write(&path, &head.text)?;
        eprintln!("snapshot `{name}`: updated {}", relative(settings, &path));
        return Ok(());
    }
    Err(changed_message(settings, name, &path, format, &base.text, &head.text))
}

fn changed_message(settings: &Settings, name: &str, path: &Path, format: Format, base: &str, head: &str) -> String {
    let mut message = format!("snapshot `{name}` changed ({}):\n", relative(settings, path));
    if format == Format::Json
        && let (Ok(base), Ok(head)) =
            (serde_json::from_str::<serde_json::Value>(base), serde_json::from_str::<serde_json::Value>(head))
    {
        let (changes, more) = snapshot_diff::json_changes(&base, &head, 20);
        for change in &changes {
            message.push_str("  ");
            message.push_str(&change.line());
            message.push('\n');
        }
        if more {
            message.push_str("  …and more\n");
        }
        message.push('\n');
    }
    message.push_str(&snapshot_diff::unified(base, head, 3));
    message.push_str("\nRun the tests with UPDATE_SNAPSHOTS=1 to accept the change.");
    message
}

fn write(path: &Path, text: &str) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("creating {}: {e}", dir.display()))?;
    }
    std::fs::write(path, text).map_err(|e| format!("writing {}: {e}", path.display()))
}

/// A path relative to the crate under test, for messages.
pub(crate) fn relative(settings: &Settings, path: &Path) -> String {
    path.strip_prefix(&settings.root).unwrap_or(path).display().to_string()
}

/// Blank out what Laravel changes on every request: the CSRF token in `<meta name="csrf-token">` and in hidden
/// `_token` fields, and the content hashes in Vite's built asset names (`app-B1x9Qz7c.js`).
pub(crate) fn redact_laravel_html(html: &str) -> String {
    static TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)<(?:meta|input)\b[^>]*>").unwrap());
    static CSRF: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"(?i)\bname\s*=\s*["']?(?:csrf-token|_token)["'\s>/]"#).unwrap());
    static VALUE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"(?i)(\b(?:content|value)\s*=\s*)("[^"]*"|'[^']*')"#).unwrap());
    static VITE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(/assets/[A-Za-z0-9_./-]*?[A-Za-z0-9_])-[A-Za-z0-9_-]{8}(\.(?:js|mjs|css))\b").unwrap()
    });

    let html = TAG.replace_all(html, |tag: &regex::Captures<'_>| {
        let tag = &tag[0];
        if CSRF.is_match(tag) {
            VALUE.replace_all(tag, format!("${{1}}\"{IGNORED}\"")).into_owned()
        } else {
            tag.to_owned()
        }
    });
    VITE.replace_all(&html, format!("${{1}}-{IGNORED}${{2}}")).into_owned()
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn settings(dir: &Path, vars: &[(&str, &str)]) -> Settings {
        let mut vars: HashMap<String, String> = vars.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
        vars.insert("CARGO_MANIFEST_DIR".into(), dir.display().to_string());
        Settings::from_env(|name| vars.get(name).cloned())
    }

    #[test]
    fn a_missing_baseline_is_written_then_compared() {
        let dir = tempfile::tempdir().unwrap();
        let s = settings(dir.path(), &[]);
        let snapshot = Snapshot::named("api/users/show");

        snapshot.verify(&s, Format::Json, r#"{"name":"Taylor","id":1}"#).unwrap();
        let written = std::fs::read_to_string(dir.path().join("tests/__snapshots__/api/users/show.json")).unwrap();
        assert_eq!(written, "{\n  \"id\": 1,\n  \"name\": \"Taylor\"\n}\n");

        // Key order and formatting don't count.
        snapshot.verify(&s, Format::Json, r#"{ "id": 1, "name": "Taylor" }"#).unwrap();

        let error = snapshot.verify(&s, Format::Json, r#"{"id":1,"name":"Abigail"}"#).unwrap_err();
        assert!(
            error.contains("snapshot `api/users/show` changed (tests/__snapshots__/api/users/show.json)"),
            "{error}"
        );
        assert!(error.contains("  name: \"Taylor\" → \"Abigail\""), "{error}");
        assert!(error.contains("-  \"name\": \"Taylor\""), "{error}");
        assert!(error.contains("+  \"name\": \"Abigail\""), "{error}");
        assert!(error.contains("UPDATE_SNAPSHOTS=1"), "{error}");
    }

    #[test]
    fn ci_refuses_to_create_baselines() {
        let dir = tempfile::tempdir().unwrap();
        let s = settings(dir.path(), &[("CI", "true")]);
        let error = Snapshot::named("home").verify(&s, Format::Text, "hello").unwrap_err();
        assert!(error.contains("has no baseline at tests/__snapshots__/home.txt"), "{error}");
        assert!(!dir.path().join("tests/__snapshots__/home.txt").exists());

        let s = settings(dir.path(), &[("CI", "true"), ("UPDATE_SNAPSHOTS", "1")]);
        Snapshot::named("home").verify(&s, Format::Text, "hello").unwrap();
        assert!(dir.path().join("tests/__snapshots__/home.txt").exists());
    }

    #[test]
    fn update_mode_overwrites_a_changed_baseline() {
        let dir = tempfile::tempdir().unwrap();
        let snapshot = Snapshot::named("report");
        snapshot.verify(&settings(dir.path(), &[]), Format::Text, "one\n").unwrap();
        snapshot.verify(&settings(dir.path(), &[("UPDATE_SNAPSHOTS", "1")]), Format::Text, "two\n").unwrap();
        snapshot.verify(&settings(dir.path(), &[]), Format::Text, "two\n").unwrap();
    }

    #[test]
    fn ignore_rules_blank_out_volatile_values() {
        let dir = tempfile::tempdir().unwrap();
        let s = settings(dir.path(), &[]);
        let snapshot = Snapshot::named("invoice").ignoring(["$.generated_at", r"INV-\d+"]);
        snapshot.verify(&s, Format::Json, r#"{"generated_at":"2026-12-01","ref":"INV-1"}"#).unwrap();
        snapshot.verify(&s, Format::Json, r#"{"generated_at":"2026-12-02","ref":"INV-2"}"#).unwrap();
        let stored = std::fs::read_to_string(dir.path().join("tests/__snapshots__/invoice.json")).unwrap();
        assert!(stored.contains("[ignored]") && !stored.contains("2026"), "{stored}");
    }

    #[test]
    fn html_compares_without_attribute_order_or_csrf_tokens() {
        let dir = tempfile::tempdir().unwrap();
        let s = settings(dir.path(), &[]);
        let snapshot = Snapshot::named("posts/create");
        let first = r#"<html><head><meta name="csrf-token" content="abc123"><script src="/build/assets/app-B1x9Qz7c.js"></script></head>
            <body><form><input type="hidden" name="_token" value="abc123"><input class="a" id="b"></form></body></html>"#;
        let second = r#"<html><head><meta content="zzz999" name="csrf-token"><script src="/build/assets/app-Xk2PqR8m.js"></script></head><body><form><input value="zzz999" name="_token" type="hidden"><input id="b" class="a"></form></body></html>"#;
        snapshot.verify(&s, Format::Html, &redact_laravel_html(first)).unwrap();
        snapshot.verify(&s, Format::Html, &redact_laravel_html(second)).unwrap();

        let error = snapshot
            .verify(&s, Format::Html, &redact_laravel_html(&second.replace("id=\"b\"", "id=\"c\"")))
            .unwrap_err();
        assert!(error.contains("id=\"c\""), "{error}");
    }

    #[test]
    fn laravel_redaction_leaves_other_values_alone() {
        let html = r#"<meta name="description" content="Pricing"><input name="email" value="a@b.c"><link href="/build/assets/app-B1x9Qz7c.css"><img src="/img/logo-12345678.png">"#;
        let out = redact_laravel_html(html);
        assert!(out.contains(r#"content="Pricing""#), "{out}");
        assert!(out.contains(r#"value="a@b.c""#), "{out}");
        assert!(out.contains("/build/assets/app-[ignored].css"), "{out}");
        assert!(out.contains("/img/logo-12345678.png"), "{out}");
    }

    #[test]
    fn invalid_names_and_rules_fail_clearly() {
        let dir = tempfile::tempdir().unwrap();
        let s = settings(dir.path(), &[]);
        let error = Snapshot::named("../escape").verify(&s, Format::Text, "x").unwrap_err();
        assert!(error.contains("`.` or `..`"), "{error}");
        let error = Snapshot::named("ok").ignoring(["("]).verify(&s, Format::Text, "x").unwrap_err();
        assert!(error.starts_with("snapshot `ok`:"), "{error}");
    }
}
