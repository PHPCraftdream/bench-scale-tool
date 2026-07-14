# Contributing to bench-scale-tool

Thanks for considering a contribution. This is a small, single-purpose
crate with a deliberately narrow scope — read `README.md`'s "Ideology" and
"What this tool deliberately is NOT" sections first, especially if your
change would add statistical machinery (bootstrap CIs, outlier detection,
regression analysis). That's out of scope by design; Criterion already
covers it well.

## Before you start

- **Bug fix or small improvement** — open a PR directly, no need to file
  an issue first.
- **New feature or API change** — open an issue describing the use case
  before writing code, so we can agree on the approach (especially
  anything touching the `Harness` public API or the manifest file format).

## Local setup

```bash
git clone https://github.com/PHPCraftdream/bench-scale-tool
cd bench-scale-tool
cargo build --all-features
```

MSRV is **1.71** (see `rust-version` in `Cargo.toml`); code must compile
on it, not just on your local toolchain.

## Before opening a PR

Run the same checks CI runs — a PR that fails any of these won't merge:

```bash
cargo fmt --all --check
cargo clippy --workspace --all-features --all-targets -- -D warnings
cargo test --workspace
cargo test --workspace --all-features
cargo doc --all-features --no-deps
```

If `cargo fmt --all --check` reports drift, run `cargo fmt --all` — this
is a single small crate, not a workspace, so a full-repo format pass is
safe here (unlike a large monorepo where that would pollute unrelated
diffs).

## Tests

- New behavior in `src/lib.rs` gets a test in `src/tests/` (see
  `harness_tests.rs`, `async_tests.rs`, `filter_tests.rs`), wired through
  `src/tests/mod.rs`. Rustdoc examples are illustration only
  (`doctest = false`) — don't rely on them for coverage.
- A test that doesn't fail without your fix has no regression value —
  make sure it actually exercises the bug or the new behavior.

## Commit style

Plain, descriptive commit messages (`feat: ...`, `fix: ...`, `docs: ...`,
`ci: ...` prefixes are common in this repo's history but not mandatory).
Keep unrelated changes out of the same commit — a fix doesn't need to
carry a drive-by refactor.

## Code of Conduct

Be respectful and assume good faith. This project follows the spirit of
the [Rust Code of Conduct](https://www.rust-lang.org/policies/code-of-conduct).
