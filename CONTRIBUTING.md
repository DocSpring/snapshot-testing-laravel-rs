# Contributing

Thanks for helping. Issues and pull requests are welcome.

## Before you start

For anything larger than a small fix, open an issue first so we can agree on the approach. Security problems go
through [SECURITY.md](SECURITY.md), never a public issue.

## Working on it

The browser tests need Chromium. Install the version CI pins:

```sh
npx playwright@1.65.2 install --with-deps --only-shell chromium
```

Then:

```sh
cargo fmt --all
cargo clippy --all-targets --all-features -- -D warnings
cargo clippy --all-targets --no-default-features -- -D warnings
cargo test --all-features
```

The tests' own baselines are in `tests/__snapshots__` and `tests/__screenshots__`. Their screenshots show coloured
boxes only, never text, so they match on any machine with that Chromium. If you change what a fixture page draws, run
`UPDATE_SNAPSHOTS=1 cargo test` and commit the new files.

## What we look for

- A test for every change in behaviour.
- Docs on every public item, saying what it does and when it fails.
- No new dependency without a reason, and none that needs a C toolchain: the crate is a dev-dependency of other
  people's apps, so it must build anywhere `cargo test` does. Anything for the browser goes behind the `browser`
  feature.
- An entry in `CHANGELOG.md` under Unreleased.

By contributing, you agree that your contributions are licensed under the Apache-2.0 licence.

## Releasing

1. Move the `CHANGELOG.md` entries from Unreleased into a new `## [x.y.z] - YYYY-MM-DD` section, and set the same
   version in `Cargo.toml`.
2. Commit, then push a tag `vx.y.z`. The release workflow checks the tag matches the crate's version, publishes it
   to crates.io through trusted publishing (GitHub's OIDC token; the repository keeps no crates.io secret), and
   creates the GitHub release from the changelog.
