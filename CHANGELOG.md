# Changelog

All notable changes are listed here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and the crate follows [semantic versioning](https://semver.org/).

## [Unreleased]

## [0.2.0] - 2026-12-10

### Changed

- Requires Laravel Rust 0.3 (was 0.1). The example app declares its migrations at module level and takes
  `Transaction`, as Laravel Rust 0.3's upgrade guide says.
- Laravel Rust 0.3 no longer turns on `serde_json/arbitrary_precision`, so a typed client such as chromiumoxide would
  now work. The built-in Chrome DevTools Protocol client stays: it is lighter and uses `--remote-debugging-pipe`, so
  Chrome exits with the test binary, where chromiumoxide connects only over a WebSocket. Measured on one machine,
  chromiumoxide made a clean build of the crate 80% longer (24 s to 43 s), added 23 crates, made the browser test
  binary 85 MB larger (399 to 485 MB) and the browser tests about 13% slower.

## [0.1.0] - 2026-12-02

### Added

- HTML, JSON and text snapshot assertions on Laravel Rust's `TestResponse` (`assert_matches_snapshot` and friends)
  and as functions, with baselines in `tests/__snapshots__`. HTML ignores attribute order, CSRF tokens and Vite's
  asset hashes; JSON ignores key order; `Snapshot::ignoring` blanks out values that change on every run.
- Browser tests (`browser` feature, on by default): `app.browse()` opens headless Chrome on the test's own
  application, with Dusk-style steps (`visit`, `click_link`, `type_into`, `press`, `wait_for_text`, `assert_see`).
- Screenshot assertions for pages and elements, with baselines per platform in `tests/__screenshots__`, frozen
  animations, and every changed screenshot in a test reported at once with an actual and a diff image.
- `UPDATE_SNAPSHOTS=1` to accept changes; missing baselines fail in CI instead of being written.
- A small built-in Chrome DevTools Protocol client over `--remote-debugging-pipe`, the transport Playwright and
  Puppeteer use: Chrome exits with the test binary, and Laravel Rust's `serde_json/arbitrary_precision` feature
  can't break it (it breaks typed clients such as chromiumoxide, whose tests then hang).
- `examples/todo`: a small Laravel Rust app with snapshot and browser tests.
- Failure artifacts go to the test binary's own target directory, so a workspace member's land in the workspace's
  `target/snapshot-testing`.
- Optional VisualCI review: with `VISUALCI_TOKEN` set, snapshots go to VisualCI through its `visualci` CLI. Local
  runs (`VISUALCI_MODE=local`, or no `CI`) fail each test on a change; CI runs never fail.
