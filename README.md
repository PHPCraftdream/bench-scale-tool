# bench-scale-tool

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
bench-scale-tool = { path = "…/bench-scale-tool" }  # or a version once published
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
  manifest key; the manifest dir locates `bench-iters.txt` at the workspace
  root (assumes the standard `<workspace>/crates/<name>` layout).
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

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT license ([LICENSE-MIT](LICENSE-MIT))

at your option.

Unless you explicitly state otherwise, any contribution intentionally
submitted for inclusion in the work by you, as defined in the Apache-2.0
license, shall be dual licensed as above, without any additional terms or
conditions.
