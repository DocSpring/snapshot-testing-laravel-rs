# snapshot-testing-laravel

Snapshot testing for [Laravel Rust](https://laravel.com/rust) apps: browser screenshots, plus HTML, JSON and text
snapshots of your responses. A changed page fails its test with a diff, and `UPDATE_SNAPSHOTS=1 cargo test` accepts
the change.

```rust
use laravel::testing::prelude::*;
use snapshot_testing_laravel::prelude::*;

#[laravel::test]
async fn the_pricing_page_looks_right(app: Application) -> laravel::Result<()> {
    let browser = app.browse().await?;

    browser.visit("/pricing").await?.assert_see("Pro").await?;
    browser.assert_screenshot("pricing/desktop").await?;

    browser.resize(390, 844).await?.assert_screenshot("pricing/mobile").await?;
    Ok(())
}

#[laravel::test]
async fn the_api_matches_its_snapshot(app: Application) {
    app.get("/api/users/1")
        .await
        .assert_ok()
        .assert_matches_snapshot_ignoring("api/users/show", ["$.updated_at"]);
}
```

The browser opens your test's own application, served on a free local port. It sees the test's database
transaction, fakes and clock, so `refresh_database` works with browser tests and they run in parallel like any other
test.

[`examples/todo`](examples/todo) is a small Laravel Rust app laid out like a new one (migrations, route files,
`src/testing.rs`), with snapshot tests in [`tests/pages.rs`](examples/todo/tests/pages.rs), browser tests in
[`tests/browser.rs`](examples/todo/tests/browser.rs), and its committed baselines. Run it with
`cargo test -p todo-example`.

## Installing

```toml
[dev-dependencies]
snapshot-testing-laravel = "0.1"
```

Browser tests need Chrome or Chromium. Screenshots change a little between Chrome versions, so pin one with
Playwright's installer (no Node.js code in your project; `npx` only downloads the browser):

```sh
npx playwright@1.65.2 install --with-deps --only-shell chromium
```

The crate uses, in order: `CHROME_PATH` or `CHROME`, the newest Chromium in Playwright's cache, then an installed
Chrome or Chromium. For snapshots only, turn the browser off and nothing to do with Chrome is compiled:

```toml
snapshot-testing-laravel = { version = "0.1", default-features = false }
```

## Snapshots

Each assertion compares with a file in `tests/__snapshots__`, named after the snapshot: `posts/index` is
`tests/__snapshots__/posts/index.html`. Commit these files with your code.

```rust
// On a TestResponse: compared as HTML, JSON or text according to its Content-Type.
app.get("/posts").await.assert_ok().assert_matches_snapshot("posts/index");
app.get("/feed.xml").await.assert_matches_text_snapshot("feed");

// Any value.
assert_matches_json_snapshot("reports/monthly", &report);
assert_matches_html_snapshot("emails/welcome", &mail.html);
assert_matches_snapshot("cli/help", &output);
```

Only real changes count:

- **HTML** is compared with attributes sorted and one node per line, so attribute order and whitespace between
  tags don't matter. CSRF tokens (`<meta name="csrf-token">`, `_token` fields) and the content hashes in Vite's
  asset names (`app-B1x9Qz7c.js`) are ignored.
- **JSON** is compared with keys sorted and pretty-printed, and a failure lists the changed paths before the diff.
- **Values that change on every run** are ignored with JSON paths (rules starting with `$`) or regular expressions:

  ```rust
  Snapshot::named("api/orders/show")
      .ignoring(["$.created_at", "$.items[*].id", r"ord_[0-9a-z]{24}"])
      .assert_response(&response);
  ```

A failure shows a unified diff:

```text
snapshot `api/users/show` changed (tests/__snapshots__/api/users/show.json):
  name: "Taylor" → "Abigail"

@@ -1,4 +1,4 @@
 {
   "id": 1,
-  "name": "Taylor",
+  "name": "Abigail",
...
Run the tests with UPDATE_SNAPSHOTS=1 to accept the change.
```

## Browser tests

`app.browse()` opens a browser with its own cookies and storage. Steps read like Laravel Dusk's:

```rust
let browser = app.browse().await?;

browser.visit("/login").await?;
browser.type_into("email", "taylor@example.com").await?;   // by name, or a CSS selector
browser.type_into("password", "secret").await?;
browser.press("Log in").await?;                             // a button, by its text
browser.wait_for_text("Dashboard").await?;
browser.assert_path_is("/dashboard").await?;

browser.click_link("Settings").await?;
browser.click("#theme-toggle").await?;
browser.select("timezone", "Pacific/Auckland").await?;
browser.assert_see("Saved").await?.assert_dont_see("Error").await?;
let total = browser.text("#total").await?;
let count = browser.script("document.querySelectorAll('.row').length").await?;
```

Options for a test that needs another viewport, colour scheme or locale:

```rust
let browser = app
    .browse_with(BrowserOptions::new().viewport(390, 844).dark_mode().timezone("Pacific/Auckland"))
    .await?;
```

## Screenshots

`assert_screenshot` compares a full-page screenshot with `tests/__screenshots__/<name>.<platform>.png`. Browsers draw
text differently on each operating system, so baselines are kept per platform: `chromium-linux`, `chromium-mac` or
`chromium-windows` (set another with `SNAPSHOT_PLATFORM` or `BrowserOptions::platform`).

```rust
browser.assert_screenshot("dashboard/1280-light").await?;
browser.element("#revenue-chart").await?.assert_screenshot("dashboard/chart").await?;
```

A changed screenshot doesn't stop the test. The test fails once, when its browser is dropped (or at
`browser.finish()?`), listing every screenshot that changed, so one run shows them all:

```text
screenshot `dashboard/1280-light` (chromium-linux) changed: 1840 pixels (0.180%) differ, most of them in the 64×64 area at (912, 340).
  baseline: tests/__screenshots__/dashboard/1280-light.chromium-linux.png
  actual:   target/snapshot-testing/screenshots/dashboard/1280-light.chromium-linux.actual.png
  diff:     target/snapshot-testing/screenshots/dashboard/1280-light.chromium-linux.diff.png
Run the tests with UPDATE_SNAPSHOTS=1 to accept the change.
```

The diff image shows changed pixels in red over the new screenshot. Set `SNAPSHOT_FAIL_FAST=1` to fail at the first
change instead.

Comparison is exact by default. Before each screenshot the crate freezes CSS animations and transitions, hides the
text caret, waits for web fonts and two drawn frames, and the browser asks for reduced motion, UTC and `en-US`. What's
left to you is what only your app knows: seed fake data with fixed values, freeze the clock with `app.travel_to(..)`,
and don't load images or fonts from other sites. VisualCI's guide to
[deterministic screenshots](https://visualci.com/docs/screenshots/deterministic/) covers the rest. If a page still
differs by a few anti-aliased pixels, `BrowserOptions::threshold(0.1)` uses pixelmatch's colour threshold and ignores
anti-aliasing.

Screenshot names are file paths, so keep them stable and readable (`settings/billing/390-dark`): never a counter or
a timestamp.

## Updating baselines

| | Missing baseline | Changed |
| --- | --- | --- |
| `cargo test` | Written, test passes | Test fails with a diff |
| `CI=true cargo test` | Test fails (a missing file can't pass by accident) | Test fails with a diff |
| `UPDATE_SNAPSHOTS=1 cargo test` | Written | Overwritten |

Review the changed files in your diff before committing them, like any other code.

## In CI

Run the tests on the platform your baselines were made on, with the same pinned Chromium. On GitHub Actions:

```yaml
- uses: actions/setup-node@v4
  with:
    node-version: 22
- run: npx -y playwright@1.65.2 install --with-deps --only-shell chromium
- run: cargo test --locked
- if: failure()
  uses: actions/upload-artifact@v4
  with:
    name: screenshots
    path: target/snapshot-testing/
```

If you develop on a Mac and run CI on Linux, keep both sets of baselines (`.chromium-mac.png` and
`.chromium-linux.png`), or make the Linux ones in a Linux container.

## VisualCI

Keeping PNGs in git and reading diffs in a terminal works well for a handful of screenshots. For many, or when
changes need someone's approval, [VisualCI](https://visualci.com) keeps the baselines instead and shows each change
side by side on the pull request. This crate sends snapshots there when `VISUALCI_TOKEN` is set (and
`VISUALCI_DISABLED` isn't), using VisualCI's `visualci` command-line tool:

```sh
curl -fsSL https://visualci.com/install.sh | VISUALCI_VERSION=0.2.10 sh
export VISUALCI_TOKEN=vci_...
visualci test -- cargo test
```

`visualci test` creates one build for the whole run, so every test binary Cargo starts adds to it, and finalizes it
when `cargo test` ends, even when tests fail. It exits with `cargo test`'s status.

- In CI, a changed snapshot doesn't fail the test: the pull request's check waits until the change is approved on
  VisualCI.
- On your machine, each test fails once, listing every snapshot it changed with a link to review it. Approving it
  there makes it your branch's baseline. `visualci test` sets `VISUALCI_MODE` to `local` or `ci`; without it, a run
  is CI when `CI` is set.
- Nothing is written to `tests/__snapshots__` or `tests/__screenshots__`.

In CI, install the CLI too, so `visualci` is on the `PATH` (or set `VISUALCI_CLI` to its path), and set
`VISUALCI_TOKEN` from a secret:

```yaml
- run: curl -fsSL https://visualci.com/install.sh | VISUALCI_VERSION=0.2.10 sh
- run: visualci test -- cargo test --locked
  env:
    VISUALCI_TOKEN: ${{ secrets.VISUALCI_TOKEN }}
```

## Environment variables

| Variable | Effect |
| --- | --- |
| `UPDATE_SNAPSHOTS` | Write every snapshot and screenshot as the new baseline |
| `CI` | Don't create missing baselines |
| `SNAPSHOT_FAIL_FAST` | Fail a browser test at its first changed screenshot |
| `SNAPSHOT_PLATFORM` | The screenshot platform (default `chromium-<os>`) |
| `CHROME_PATH`, `CHROME` | The browser to run |
| `VISUALCI_TOKEN` | Send snapshots to VisualCI instead of comparing with files |
| `VISUALCI_MODE` | `local` (each test fails on a change) or `ci` (nothing fails); defaults to `ci` when `CI` is set |
| `VISUALCI_CLI` | The `visualci` command's path, when it isn't on the `PATH` |
| `VISUALCI_BUILD_ID`, `VISUALCI_DISABLED`, `VISUALCI_FAIL_FAST` | As in VisualCI's other clients |

## Minimum Rust version

Rust 1.99, the same as Laravel Rust.

## License

Apache-2.0. See [LICENSE](LICENSE).

## About

snapshot-testing-laravel is built and maintained by [DocSpring](https://docspring.com), who also run
[VisualCI](https://visualci.com), a review service for visual changes in screenshots, PDFs and snapshots. Issues and
pull requests are welcome: see [CONTRIBUTING.md](CONTRIBUTING.md).
