# bench-scale-tool

[![Crates.io](https://img.shields.io/crates/v/bench-scale-tool.svg)](https://crates.io/crates/bench-scale-tool)
[![docs.rs](https://img.shields.io/docsrs/bench-scale-tool)](https://docs.rs/bench-scale-tool)
[![CI](https://github.com/PHPCraftdream/bench-scale-tool/actions/workflows/ci.yml/badge.svg)](https://github.com/PHPCraftdream/bench-scale-tool/actions/workflows/ci.yml)
[![License](https://img.shields.io/crates/l/bench-scale-tool.svg)](#license)
[![MSRV](https://img.shields.io/badge/MSRV-1.71-blue.svg)](Cargo.toml)

**A fixed-iteration benchmark harness for Rust. The harness owns the
iteration count — not the benchmark, and not a statistics engine.**

You calibrate a workload's macro-iteration count *once* against a target
wall-time, store it in a plain hand-editable manifest, and from then on the
harness runs *exactly that many* iterations with **no time cap**. Because the
count is static, the wall-time of a run becomes a direct, comparable speed
signal: optimize the code, keep the same N, watch the run get faster.

```text
# calibrate once (measure how many iters fit in 1s), pin into bench-iters.txt
cargo bench -p my-crate --bench my_bench -- --calibrate 1

# from now on: run EXACTLY that many iterations, no time cap
cargo bench -p my-crate --bench my_bench
#   record_id_single/new     8217408 iters   1081.5 ms   131.6 ns/op
#   `record_id` wall 1.083s   SUM(ns/op) = 131.6

# need the whole sweep to finish faster? scale every workload's N down
# uniformly — ns/op stays a valid speed signal, only wall time shrinks
cargo bench -p my-crate --bench my_bench -- --scale 0.1   # ~10x faster
BENCH_SCALE=0.1 cargo bench -p my-crate --bench my_bench  # same, via env
```

## Ideology

Three convictions shape this tool:

1. **The benchmark should be a dumb workload.** It says *what* to run. It must
   not encode *how many times* to run, *how long* to measure, how many
   samples to take, or any warm-up policy. Those are scaling decisions, and
   scaling belongs to the harness. A benchmark that hard-codes `sample_size`
   or a measurement window has fused workload and policy — change the policy
   and you edit every benchmark.

2. **Iterations are the unit of work — time is the *result*, never the
   budget.** If you cap a benchmark at *N seconds*, then making the code twice
   as fast just doubles the iteration count and the run still takes N seconds.
   The wall-time is pinned to the budget and tells you nothing. Invert it: pin
   the *iterations*, let the *time* float, and time becomes the signal. Faster
   code → less time for the same work. The whole sweep gets faster as you
   optimize — the feedback loop shortens exactly when you want it to.

3. **The scaling factor must be visible, versionable, and hand-tunable.** The
   pinned counts live in a plain-text manifest (`bench-iters.txt`) at your
   workspace root — `<bin>::<id> = <iterations>`, one line each. Commit it.
   Diff it. Nudge a number by hand when you want a longer or shorter run.
   Delete a line to force a recalibration. No opaque binary state under
   `target/`, no framework-owned baseline database.

The workflow is therefore two-phase and mostly manual, by design:

- **Calibrate** (`--calibrate <secs>`) — rarely, by hand: run each workload
  for a fixed wall-time, count the macro iterations, write them to the
  manifest. This is the "эталон" (reference) capture.
- **Run** (default) — constantly: read the pinned counts, run exactly that
  many iterations, report per-workload `ns/op` and the run's total wall-time.

Recalibrate only when a count has drifted far enough that a run is now
uselessly short or long — a big algorithmic change, a new machine. Day to
day, the count is a fixed ruler you measure against.

## Why existing tools didn't fit

We built this after fighting Criterion (and looking hard at the alternatives)
on a large, bench-heavy database workspace. Every mainstream option got in the
way of *managing* the benchmarks:

### Criterion

- **Time-adaptive by construction — you cannot pin iterations.** Criterion
  runs however many iterations fit into a measurement window and divides. Its
  `--profile-time` mode is *also* time-based (run for T seconds, adaptive
  count). There is no "run exactly N iterations" knob. The only escape hatch,
  `iter_custom`, corrupts Criterion's own statistics the moment you disobey
  the iteration count it hands you. **Fixed-iteration measurement and correct
  Criterion statistics are mutually exclusive by design.**
- **Constant sweep wall-time → useless as an aggregate speed signal.** Because
  each bench measures for a fixed window, the total time to sweep a whole
  workspace is ~constant no matter how fast the code is. You can't glance at
  "the sweep took 4m instead of 6m" and conclude anything.
- **It imposes constants on the benchmark author.** `sample_size`,
  `measurement_time`, `warm_up_time` are knobs baked into each benchmark (or a
  shared helper the benchmark calls). The benchmark *knows* its measurement
  policy. We wanted the opposite: benchmarks know nothing, the harness scales.
- **Opaque, non-diffable state.** Baselines and estimates live in a
  machine-managed `target/criterion` tree. There is no simple, versionable,
  hand-editable "run this workload N times" you can pin in git and tune.
- **Heavy dependency & compile cost for machinery you often ignore.**
  Bootstrap resampling, outlier detection, plotters/HTML reports, a wide dep
  tree — all paid for on every build, even when all you want is a quick "did
  the system get faster" pulse.

### `test::Bencher` (libtest `#[bench]`)

- Nightly-only, and *also* time/iteration-adaptive under the hood (it scales
  iterations to a target and reports ns/iter). Same "harness decides
  iterations, you can't pin them" problem, with fewer knobs and no stable
  toolchain.

### iai / iai-callgrind

- Measures **instruction counts via Cachegrind**, not wall-time. Great for
  noise-free CI deltas, but it needs Valgrind, is effectively Linux-only, and
  instruction count is not latency — it won't reflect the real cost of memory
  traffic, syscalls, or contention we actually care about. A non-starter on a
  Windows dev box.

### divan

- Nicer ergonomics than Criterion, but still a **time-sampled** model with its
  own attribute/config system imposed on each benchmark (`#[divan::bench]`,
  per-bench sample/iter attributes). It moves the constants around; it does not
  hand iteration control to a separate, manifest-driven scaler.

### The common thread

Every one of them **couples the workload to a measurement policy** and
**decides the iteration count for you from a time budget**. That's fine for
publication-grade microbenchmarks with statistical rigor. It's actively in the
way when what you want is: a fixed ruler, owned outside the benchmark,
version-controlled, hand-tunable, whose *run time is the speed signal*.

## What this tool deliberately is NOT

Honest tradeoffs — this is a scaling harness, not a statistics engine:

- **No statistical rigor.** No bootstrap confidence intervals, no outlier
  detection, no regression analysis. You get `ns/op = elapsed / N` and a total.
  For publication-grade numbers or subtle-regression hunting, reach for
  Criterion or a real profiler. This is a *pulse*: is the codebase faster or
  slower, and by roughly how much.
- **Harness call overhead is included.** Each iteration is one `dyn FnMut`
  dispatch plus your workload; the reported `ns/op` includes that dispatch.
  It's constant across runs, so *deltas* are honest, but absolute numbers run
  a little high versus an inlined microbench.
- **Per-call timer overhead on `bench_batched`/`bench_batched_async`.**
  Because setup must interleave with measurement, these two variants pay one
  `Instant::now()` pair per iteration (see the module docs). `bench` /
  `bench_async` bulk-time a whole batch and pay that cost once.

## Async workloads

`bench_async` / `bench_batched_async` mirror the sync API exactly — same
setup-exclusion rules — behind the opt-in `async` Cargo feature (pulls in
`tokio`'s multi-thread runtime; sync-only consumers pay nothing for it). The
harness builds ONE shared runtime lazily on first async registration and
drives every async call through `Runtime::block_on` — your workload never
touches a runtime directly. See the crate's module-level rustdoc for a full
worked example.

## CLI — install once, run from anywhere

`bench-cli` (in `src/bin/bench-cli.rs`) drives calibration, sweeps, and
history from any target workspace. Install it once via `cargo install` —
this puts it on `PATH` (`~/.cargo/bin`, already on `PATH` on every OS), so
there is no manual build step and no path to hand-assemble per invocation:

```bash
cargo install --path /path/to/bench-scale-tool --bin bench-cli --force
```

From then on, from inside ANY target workspace (any OS shell — cmd.exe,
PowerShell, bash):

```bash
bench-cli list
bench-cli calibrate-to-budget 60
bench-cli sweep
bench-cli history
```

`bench-cli` walks up from the current directory to find the target
workspace's `Cargo.toml`/`crates/` root — it does not need to know its own
install location or the caller's. Re-run the `cargo install --force` above
after changing `bench-scale-tool`'s source to pick up the update; a plain
`scripts/bench.sh` (source-tree convenience wrapper, same repo) remains for
one-off runs from a checkout without installing.

## Library usage

Add it as a dev-dependency and give the bench a custom `main` (Cargo
`harness = false`):

```toml
# Cargo.toml
[dev-dependencies]
bench-scale-tool = "0.1"
# still on a checkout, not yet using the published crate?
# bench-scale-tool = { path = "…/bench-scale-tool" }
# add `features = ["async"]` if any bench in this crate uses
# bench_async / bench_batched_async

[[bench]]
name = "my_bench"
harness = false
```

```rust
// benches/my_bench.rs
use std::hint::black_box;
use bench_scale_tool::Harness;

fn main() {
    let mut h = Harness::new("my_bench", env!("CARGO_MANIFEST_DIR"));
    h.bench("group/case_a", || { black_box(work_a()); });
    h.bench("group/case_b", || { black_box(work_b()); });
    h.run();
}
```

- `Harness::new(bin, env!("CARGO_MANIFEST_DIR"))` — `bin` prefixes every
  manifest key; the manifest dir locates `bench-iters.txt` by walking up from
  `crate_manifest_dir` to the nearest ancestor `Cargo.toml` declaring
  `[workspace]` — any workspace layout works (flat, `crates/<name>`, or
  deeper nesting), not just a fixed number of directory levels.
- Put `black_box` around each workload's result inside the closure, exactly as
  you would with Criterion's `b.iter`, so the computation is not elided.
- `--calibrate <secs>` writes/updates the manifest; no args runs the pinned
  fixed-iteration sweep. A workload with no manifest entry is not an error: it
  is JIT-calibrated on the spot (1s budget), the manifest is updated in
  memory, and the file is rewritten to disk at the end of the run.
- `--scale <factor>` (or the `BENCH_SCALE` env var, same effect, arg wins if
  both are set) uniformly multiplies every workload's calibrated N for that
  run only — the manifest is never rewritten. Use this to bound how long a
  full sweep across many bench binaries takes without re-calibrating
  anything: `--scale 0.1` runs ~10x fewer iterations per workload, so the
  sweep finishes ~10x faster, and every workload is still scaled by the same
  factor — relative proportions (and `ns/op`, which is always
  `elapsed / actual_iterations_run`) stay comparable across scales. Default
  `1.0` (the full calibrated count); non-positive values fall back to `1.0`.
- A bare positional substring (e.g. `cargo bench --bench my_bench -- new`)
  filters which workloads run/recalibrate — only those whose `<bin>::<id>`
  or `<id>` contains it. Combine with the flags in any order. See
  [Recipe 3](#recipe-3-optimize-one-workload) below — this is the direct
  binding for `bench-cli run`'s mask.

## Recipes — the three things this tool is for

Everything below assumes `bench-cli` is installed (`cargo install --path
/path/to/bench-scale-tool --bin bench-cli --force`) and run from anywhere
inside your target workspace.

### Recipe 1: manage the benchmark suite

You have dozens of `[[bench]]` targets scattered across crates and want one
place to see, calibrate, and run all of them.

```bash
# what benches exist, and in which crate?
bench-cli list
#   shamir-engine             backend_matrix
#   shamir-engine             filter_eval
#   shamir-types              record_id
#   ...
#   42 bench targets total.

# calibrate every target that has no manifest entry yet, 1s/workload
bench-cli calibrate-all
# killed halfway through? just re-run — already-calibrated targets are
# skipped (bench-iters.txt IS the checkpoint), so it resumes where it left off
bench-cli calibrate-all

# force-recalibrate everything (e.g. after a machine change)
bench-cli calibrate-all --force

# run the full suite once, exactly at the pinned counts
bench-cli sweep
```

`bench-iters.txt` (workspace root) is the single artifact all of this reads
and writes — plain text, diffable, meant to be committed. Nudge a count by
hand, or delete a line to force its recalibration on the next run.

### Recipe 2: keep the whole sweep's wall-time on a budget

A 40-bench sweep that takes 20 minutes doesn't get run before every commit.
Pin it to a target duration once:

```bash
# probe -> measure -> scale -> confirm, so a plain `sweep` lands close to 60s
bench-cli calibrate-to-budget 60

# from now on, this is a ~60s pulse check — run it before/after any perf change
bench-cli sweep

# need it even faster for a quick day-to-day glance? scale down for THIS run
# only, without touching the manifest:
bench-cli sweep 0.25            # ~4x faster, ns/op stays comparable

# track it over time
bench-cli history               # table of the last 10 sweeps
bench-cli history-diff          # per-workload delta between the last 2 sweeps
bench-cli history-diff 1 5      # most recent vs. 5 sweeps ago
```

Re-run `calibrate-to-budget` again whenever the suite grows enough that a
plain `sweep` has drifted far from the target.

### Recipe 3: optimize ONE workload

This is the tight loop: change code, measure just the one thing you're
touching, see the delta, repeat — without waiting for 40 unrelated benches
to run first.

```bash
# a single workload, 5 back-to-back runs for a stable reading, quick scale
# so each round is fast while you iterate:
bench-cli run shamir-types record_id record_id_single/new -n 5 --scale 0.05
#   workload                                       runs        best      median        mean    Δ median
#   record_id::record_id_single/new                   5      118.20      120.40      121.05      -3.2% fast

# a MASK, not a single name — every workload whose id contains the
# substring runs together (same repeat count, same report):
bench-cli run shamir-types record_id record_id_single -n 3
#   record_id::record_id_single/new                   3         ...
#   record_id::record_id_single/push_into_fresh_vec    3         ...

# `--only` is the same thing, spelled as a flag (handy when scripting):
bench-cli run shamir-engine backend_matrix --only fjall -n 3 --scale 0.5

# compare against a FIXED point instead of the rolling baseline (e.g. you
# want every attempt this session measured against the pre-optimization
# number, not against your last attempt):
bench-cli run shamir-types record_id new -n 5           # baseline = this run
bench-cli run shamir-types record_id new -n 5 --keep-baseline  # attempt 1
bench-cli run shamir-types record_id new -n 5 --keep-baseline  # attempt 2
```

Each `run` reports `best` / `median` / `mean` across the `-n`/`--repeat`
runs and a `Δ median` against `bench-run-baselines.txt` (workspace root, one
section per bench, rolling — each `run` overwrites its bench's section
unless `--keep-baseline`). No mask → every workload in that one bench runs.
This never touches `bench-iters.txt` or `bench-history.log` — `run` is a
throwaway, as-fast-as-possible loop; `sweep` is the recorded, whole-suite
signal.

## Generated files (gitignore these)

`bench-cli` writes three convenience files at the workspace root, all
machine-local and safe to delete or gitignore — none of them are the
"эталон" (that's `bench-iters.txt`, meant to be committed):

- `bench-run.log` — live progress mirror for the long multi-target commands
  (`calibrate-all`, `sweep`, `calibrate-to-budget`), truncated fresh each run.
- `bench-history.log` — one record per `sweep`, read by `history` /
  `history-diff`. Local trend data, not a shared team ledger.
- `bench-run-baselines.txt` — rolling per-bench baselines for `run`'s
  `Δ median` column.

```gitignore
/bench-run.log
/bench-history.log
/bench-run-baselines.txt
```

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md) for local setup and the PR gate.
See [CHANGELOG.md](CHANGELOG.md) for release history.

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT license ([LICENSE-MIT](LICENSE-MIT))

at your option.

Unless you explicitly state otherwise, any contribution intentionally
submitted for inclusion in the work by you, as defined in the Apache-2.0
license, shall be dual licensed as above, without any additional terms or
conditions.
