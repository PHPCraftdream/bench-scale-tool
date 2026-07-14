# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.1.0] - 2026-07-14

Initial public release.

### Added

- Fixed-iteration benchmark harness (`Harness::bench` / `bench_batched` /
  `bench_async` / `bench_batched_async`) — the harness owns the macro
  iteration count instead of a time-adaptive statistics engine.
- `--calibrate <secs>` to pin a workload's iteration count into a plain,
  hand-editable manifest (`bench-iters.txt`); JIT self-calibration for any
  workload missing from the manifest.
- `--scale <factor>` / `BENCH_SCALE` env var to uniformly scale every
  workload's iteration count for a single run without rewriting the manifest.
- A bare positional substring filter to run/recalibrate only the matching
  workloads.
- `bench-cli` — a cross-platform CLI, installable once via `cargo install`,
  driving calibration, sweeps, and history from any target workspace:
  `list`, `calibrate-all`, `calibrate-to-budget`, `sweep`, `history`,
  `history-diff`, `run`.
- `bench-cli run` — a focused optimize-loop command: repeat one workload (or
  a substring mask) `-n` times, aggregate best/median/mean, and diff against
  a rolling per-bench baseline file (`--keep-baseline` to pin a fixed point
  of comparison instead).
- Layout-agnostic workspace/target discovery — works on flat repos and
  `crates/<name>` layouts alike.
- Opt-in `async` Cargo feature (`bench_async` / `bench_batched_async`) behind
  a lazily-built shared `tokio` runtime; sync-only consumers pay nothing for
  it.
- GitHub Actions CI (test matrix across Linux/Windows/macOS, fmt + clippy,
  docs, MSRV 1.71 check) and a `release.yml` workflow publishing to
  crates.io on `v*.*.*` tag push.

[Unreleased]: https://github.com/PHPCraftdream/bench-scale-tool/compare/v0.1.0...HEAD
[0.1.0]: https://github.com/PHPCraftdream/bench-scale-tool/releases/tag/v0.1.0
