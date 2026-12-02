# Security policy

## Reporting a vulnerability

Please don't open a public issue. Report it privately through GitHub's
[private vulnerability reporting](https://github.com/DocSpring/snapshot-testing-laravel-rs/security/advisories/new).

Include what you found, how to reproduce it, and which versions it affects. We'll reply as soon as we can and keep
you updated until it's fixed. Once a fix is released, we publish a GitHub security advisory and a RustSec advisory,
and credit you unless you'd rather we didn't.

## Supported versions

The latest minor version gets security fixes. Before 1.0, that's the latest 0.x release.

## Scope

This crate runs in tests, not in production. In scope: anything that lets a test run reach outside what it should,
such as a snapshot name that writes outside `tests/__snapshots__`, or the local test server listening beyond
`127.0.0.1`. Out of scope: Chrome itself, and what the pages your tests open do inside it.
