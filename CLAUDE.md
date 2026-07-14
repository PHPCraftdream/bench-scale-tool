# CLAUDE.md — bench-scale-tool

Guidance for any agent (human or AI) working in this repository.

## What this crate is

A fixed-iteration benchmark harness. The harness owns the iteration count —
never the benchmark, never a statistics engine. See `README.md`'s
"Ideology" and "Why existing tools didn't fit" sections before touching
`src/lib.rs`; almost every design choice here is a deliberate reaction to
Criterion's time-adaptive model, not an oversight.

**This is explicitly not a statistics engine.** Do not add bootstrap
confidence intervals, outlier detection, or regression analysis — that
scope is out of bounds by design (see README "What this tool deliberately
is NOT"). If a request pulls in that direction, point back to Criterion
instead of building it here.

## Layout

- `src/lib.rs` — the `Harness` API (`bench`, `bench_batched`, `bench_async`,
  `bench_batched_async`), calibration, manifest I/O, `--scale`/filter logic.
- `src/bin/bench-cli.rs` — the standalone CLI (`list`, `calibrate-all`,
  `calibrate-to-budget`, `sweep`, `history`, `history-diff`, `run`).
- `src/tests/` — `harness_tests.rs`, `async_tests.rs`, `filter_tests.rs`,
  wired via `src/tests/mod.rs`. Rustdoc examples in `src/lib.rs` are
  `ignore`d fences (illustration only, see `[lib] doctest = false` in
  `Cargo.toml`) — every one has a real, executed equivalent here. Add new
  behavior as a test in this directory, not as a doctest.
- `scripts/bench.sh` — source-tree convenience wrapper for one-off runs
  from a checkout without installing `bench-cli`.

## Testing and lint gate

No custom test wrapper here — this is a single small package, not a
workspace with a hang-prone matrix. Mirror what `.github/workflows/ci.yml`
runs, in this order, before any commit:

```bash
cargo fmt --all --check
cargo clippy --workspace --all-features --all-targets -- -D warnings
cargo test --workspace
cargo test --workspace --all-features
cargo doc --all-features --no-deps          # RUSTDOCFLAGS=-D warnings in CI
```

MSRV is **1.71** (`rust-version` in `Cargo.toml`) — don't introduce syntax
or stdlib APIs newer than that without bumping it deliberately (and
updating `README.md`'s MSRV badge + `ci.yml`'s `msrv` job in the same
commit).

## Release process

Tagging `vX.Y.Z` on `main` and pushing the tag triggers
`.github/workflows/release.yml`: verifies the tag matches
`Cargo.toml`'s version, re-runs test + lint, then `cargo publish`s to
crates.io. Bump `version` in `Cargo.toml` (and add a `CHANGELOG.md`
section) in the same commit that precedes the tag — never tag a version
that doesn't match what's committed.

## Discipline

- Keep `bench-iters.txt` and `bench-run-baselines.txt`/`bench-history.log`
  conceptually separate: the former is the committed "эталон" manifest;
  the latter are machine-local, gitignored convenience files (see README
  "Generated files"). Never add manifest-mutating logic to a `run`-style
  command, and never suggest committing the generated logs.
- Don't add new external dependencies for what the manifest-based design
  already solves by hand (no baseline database, no opaque `target/`
  state) — that tradeoff is intentional, not a gap to fill.
- Keep changes surgical — this is a small, single-purpose crate; avoid
  incidental refactors riding along with a feature or fix.
