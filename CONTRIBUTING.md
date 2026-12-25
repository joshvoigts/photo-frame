# Contributing

## Prerequisites

- A Rust toolchain (stable).
- Node.js and pnpm 9, only for the browser page tests.

## Running and testing

```sh
mkdir -p library/final
cargo run --release

cargo test
pnpm install --frozen-lockfile
pnpm test
```

Before opening a pull request, run `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test --locked`, `cargo deny check`, and `pnpm test`. Keep all of those green.

## Style

- Rust follows `rustfmt.toml` and clippy with warnings denied. Tests live in the module they exercise and describe behavior, not implementation details.
- The browser client has no build step and no JavaScript dependencies. It uses ES5 syntax deliberately, for old devices such as an iPad 2 on iOS 9.3; newer syntax can prevent an entire script from parsing. After changing client code, run `pnpm test` and check `/selftest.html` and `/walltest.html` on the target display if you have one.
- Prefer deriving state from existing state over adding trackers or fields.
- Update `README.md` and the relevant file in `docs/` when behavior or configuration changes, and record user-visible changes in `CHANGELOG.md` under Unreleased.

## Pull requests

Keep changes focused, describe what changed and why, and note any behavior a maintainer cannot verify from the test suites (for example, rendering on an old display). Do not commit a local photo library; `library/` is git-ignored.
