//! Fixed-iteration bench harness — the anti-Criterion.
//!
//! # Why
//!
//! Criterion is *time-adaptive*: it runs however many iterations fit in a
//! measurement window and divides. Total sweep wall-time is therefore a
//! constant regardless of code speed — useless as a signal — and Criterion
//! cannot pin a static iteration count without corrupting its own
//! statistics.
//!
//! # Model
//!
//! **The bench does not know its macro-iteration count. The harness owns
//! it.** A registered workload may do a small amount of internal work; the
//! harness controls how many times it is repeated (the *macro* count), and
//! that count is what makes a run take a comparable amount of time.
//!
//! 1. **Calibrate** (`--calibrate <secs>`): run each workload for a fixed
//!    wall-time, count the macro iterations that happened, and store that
//!    count (the *эталон*) in the manifest at the consuming workspace's
//!    root. Done occasionally / by hand, only when a count has drifted.
//! 2. **Run** (default, no args): read the pinned N per workload and run
//!    EXACTLY N iterations — no time cap. N is STATIC across runs, so the
//!    wall-time of the run is a direct, comparable speed signal: optimize
//!    the code → same N → less time.
//!
//! The manifest is plain hand-editable text (`bin::id = N`); pinning or
//! nudging a count is a one-line edit, and recalibration is only needed
//! when a count has drifted far from a useful run duration.
//!
//! # Methodology: separate setup from the timed work
//!
//! **Only the working part of a benchmark should ever be timed.** Fixture
//! construction, one-time allocation, and any per-iteration setup that is
//! not the thing under test must be excluded. There are exactly three
//! correct shapes — pick the one matching how your setup relates to a
//! single iteration:
//!
//! ### 1. Setup once, shared across iterations — [`Harness::bench`]
//!
//! When the workload can read the same fixture on every iteration (no
//! mutation, or mutation that doesn't invalidate later iterations), build
//! the fixture ONCE outside the closure and capture it by reference:
//!
//! ```no_run
//! use std::hint::black_box;
//! use bench_scale_tool::Harness;
//!
//! fn main() {
//!     let mut h = Harness::new("my_bench", env!("CARGO_MANIFEST_DIR"));
//!
//!     // Setup runs ONCE, at registration time — never inside the timed loop.
//!     let data: Vec<u64> = (0..10_000).collect();
//!     h.bench("sum", move || {
//!         black_box(data.iter().sum::<u64>());
//!     });
//!
//!     h.run();
//! }
//! ```
//!
//! ### 2. Setup must be fresh every iteration — [`Harness::bench_batched`]
//!
//! When the workload consumes or invalidates its input (inserting into a
//! map that must start empty, popping the one item you just pushed,
//! dropping an owned value), the setup CANNOT be shared — but it must
//! still be excluded from the timing. Use `bench_batched`: `setup` runs
//! untimed before every iteration, only `routine` is measured.
//!
//! ```no_run
//! use std::hint::black_box;
//! use std::collections::HashMap;
//! use bench_scale_tool::Harness;
//!
//! fn main() {
//!     let mut h = Harness::new("my_bench", env!("CARGO_MANIFEST_DIR"));
//!
//!     h.bench_batched(
//!         "insert_into_empty_map",
//!         // setup: NOT timed — a fresh empty map every iteration.
//!         || HashMap::<u64, u64>::new(),
//!         // routine: ONLY this is timed.
//!         |mut map| {
//!             black_box(map.insert(1, 1));
//!         },
//!     );
//!
//!     h.run();
//! }
//! ```
//!
//! Honest tradeoff: because `setup` must run between measurements,
//! `bench_batched` cannot bulk-time a batch of iterations the way
//! [`bench`](Harness::bench) does — it takes one `Instant::now()` reading
//! per iteration. For a routine that is itself only a few nanoseconds, that
//! per-call timer overhead is a real, visible fraction of the reported
//! `ns/op`. Prefer plan 1 whenever the workload tolerates a shared fixture.
//!
//! ### 3. The setup itself is what you want to measure
//!
//! Don't smuggle it into another bench's setup phase — give it its own,
//! explicit workload with [`Harness::bench`]:
//!
//! ```no_run
//! # use std::hint::black_box;
//! # use bench_scale_tool::Harness;
//! # fn build_index() -> Vec<u64> { Vec::new() }
//! # fn main() {
//! # let mut h = Harness::new("my_bench", env!("CARGO_MANIFEST_DIR"));
//! h.bench("index_build_cost", || {
//!     black_box(build_index());
//! });
//! # h.run();
//! # }
//! ```
//!
//! This keeps the manifest's per-workload N meaningful: a "build cost"
//! entry is calibrated and reported on its own terms, not hidden inside
//! another bench's numbers.
//!
//! # Async workloads (`async` feature)
//!
//! [`Harness::bench_async`] and [`Harness::bench_batched_async`] mirror
//! [`bench`](Harness::bench) / [`bench_batched`](Harness::bench_batched)
//! exactly, but the closures return futures instead of values. Enable them
//! with the `async` Cargo feature (pulls in `tokio`'s multi-thread runtime —
//! sync-only consumers pay nothing for this).
//!
//! The harness owns ONE shared [`tokio::runtime::Runtime`], built lazily on
//! the first async registration, and drives every async call through
//! [`Runtime::block_on`](tokio::runtime::Runtime::block_on). This keeps the
//! same "the harness owns the scaling policy, not the benchmark" model —
//! your workload never touches a runtime directly.
//!
//! ```no_run
//! # #[cfg(feature = "async")]
//! # mod example {
//! use std::hint::black_box;
//! use bench_scale_tool::Harness;
//!
//! async fn fetch(n: u64) -> u64 {
//!     n * 2
//! }
//!
//! fn main() {
//!     let mut h = Harness::new("my_async_bench", env!("CARGO_MANIFEST_DIR"));
//!
//!     // Plan 1 (async): shared setup, whole future timed.
//!     h.bench_async("fetch", || async {
//!         black_box(fetch(42).await);
//!     });
//!
//!     // Plan 2 (async): fresh async setup per iteration, only routine timed.
//!     h.bench_batched_async(
//!         "insert_after_async_open",
//!         || async { Vec::<u64>::new() }, // setup — NOT timed
//!         |mut v| async move {
//!             black_box(v.push(1)); // routine — ONLY this is timed
//!         },
//!     );
//!
//!     h.run();
//! }
//! # }
//! ```
//!
//! # Scope
//!
//! Sync workloads have zero required dependencies. Async workloads require
//! the `async` feature (adds `tokio`).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
#[cfg(feature = "async")]
use std::rc::Rc;
use std::time::{Duration, Instant};

/// One registered workload: either a whole-closure timing ([`Simple`]) or a
/// setup/routine split where only the routine is measured ([`Batched`]).
///
/// [`Simple`]: Workload::Simple
/// [`Batched`]: Workload::Batched
enum Workload {
    /// The whole closure is timed in bulk across a batch of iterations.
    /// Correct when the workload's setup (if any) happened once, outside
    /// the closure, at registration time — see the module docs, plan 1.
    Simple(Box<dyn FnMut()>),
    /// Each call runs an untimed `setup`, then a timed `routine`, and
    /// returns the routine's own [`Duration`]. Correct when setup must be
    /// fresh per iteration — see the module docs, plan 2. Cannot be bulk
    /// timed (setup must interleave with measurement), so this pays one
    /// `Instant::now()` pair per iteration.
    Batched(Box<dyn FnMut() -> Duration>),
}

/// A registry of named workloads for one bench binary, plus the
/// calibrate/run entry point.
///
/// Construct with the bench-binary name, register each workload with
/// [`bench`](Self::bench) or [`bench_batched`](Self::bench_batched), then
/// hand control to [`run`](Self::run) (which parses argv for
/// `--calibrate <secs>` vs. the default fixed-iteration run).
pub struct Harness {
    bin: String,
    manifest_dir: String,
    benches: Vec<(String, Workload)>,
    /// Lazily-built, shared across every async registration on this
    /// harness. `Rc` (not `Arc`) is correct: the harness drives every
    /// workload sequentially on one thread — `block_on` may use worker
    /// threads internally, but the `Runtime` handle itself is never
    /// touched from more than one place at a time.
    #[cfg(feature = "async")]
    runtime: Option<Rc<tokio::runtime::Runtime>>,
}

impl Harness {
    /// Create a harness for a bench binary.
    ///
    /// `bin` is the bench name (matches `[[bench]] name`); it prefixes every
    /// manifest key (`<bin>::<id>`). `crate_manifest_dir` MUST be
    /// `env!("CARGO_MANIFEST_DIR")` from the calling bench — it locates the
    /// consuming workspace-root manifest (`<crate>/../../bench-iters.txt`),
    /// which assumes the standard `<workspace>/crates/<name>` layout.
    pub fn new(bin: &str, crate_manifest_dir: &str) -> Self {
        Self {
            bin: bin.to_string(),
            manifest_dir: crate_manifest_dir.to_string(),
            benches: Vec::new(),
            #[cfg(feature = "async")]
            runtime: None,
        }
    }

    /// Lazily build (or return the already-built) shared tokio runtime.
    #[cfg(feature = "async")]
    fn runtime_handle(&mut self) -> Rc<tokio::runtime::Runtime> {
        if self.runtime.is_none() {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .expect("bench-scale-tool: failed to build tokio runtime");
            self.runtime = Some(Rc::new(rt));
        }
        // Existence just proved above — this can't panic.
        self.runtime.clone().expect("runtime initialized above")
    }

    /// Register a workload whose entire closure is the timed work.
    ///
    /// Use this when any setup the workload needs was already done ONCE,
    /// outside this closure (e.g. a fixture built at registration time and
    /// captured by move/reference) — see the module docs, plan 1. Put
    /// `std::hint::black_box` around the result inside `f` (exactly as with
    /// Criterion's `b.iter`) so the computation is not elided.
    pub fn bench(&mut self, id: &str, f: impl FnMut() + 'static) -> &mut Self {
        self.benches
            .push((id.to_string(), Workload::Simple(Box::new(f))));
        self
    }

    /// Register a workload whose setup must be fresh every iteration.
    ///
    /// `setup` runs once per iteration and is NOT timed; `routine` runs
    /// immediately after and IS timed. Use this when the workload consumes
    /// or invalidates its input (see the module docs, plan 2) — sharing one
    /// instance across iterations the way [`bench`](Self::bench) does would
    /// change the workload's semantics (e.g. inserting into a map that must
    /// start empty every time).
    ///
    /// Put `std::hint::black_box` around the result inside `routine`, as
    /// with [`bench`](Self::bench).
    pub fn bench_batched<T>(
        &mut self,
        id: &str,
        mut setup: impl FnMut() -> T + 'static,
        mut routine: impl FnMut(T) + 'static,
    ) -> &mut Self {
        let call = move || -> Duration {
            let state = setup();
            let start = Instant::now();
            routine(state);
            start.elapsed()
        };
        self.benches
            .push((id.to_string(), Workload::Batched(Box::new(call))));
        self
    }

    /// Async counterpart of [`bench`](Self::bench) — the whole future is
    /// timed. Requires the `async` Cargo feature. See the module docs'
    /// "Async workloads" section for a full example.
    #[cfg(feature = "async")]
    pub fn bench_async<Fut>(&mut self, id: &str, mut f: impl FnMut() -> Fut + 'static) -> &mut Self
    where
        Fut: std::future::Future<Output = ()> + 'static,
    {
        let rt = self.runtime_handle();
        let call = move || {
            rt.block_on(f());
        };
        self.benches
            .push((id.to_string(), Workload::Simple(Box::new(call))));
        self
    }

    /// Async counterpart of [`bench_batched`](Self::bench_batched) — `setup`
    /// (async) runs untimed before every iteration, only `routine` (async)
    /// is measured. Requires the `async` Cargo feature. See the module
    /// docs' "Async workloads" section for a full example.
    #[cfg(feature = "async")]
    pub fn bench_batched_async<T, FutS, FutR>(
        &mut self,
        id: &str,
        mut setup: impl FnMut() -> FutS + 'static,
        mut routine: impl FnMut(T) -> FutR + 'static,
    ) -> &mut Self
    where
        FutS: std::future::Future<Output = T> + 'static,
        FutR: std::future::Future<Output = ()> + 'static,
    {
        let rt = self.runtime_handle();
        let call = move || -> Duration {
            let state = rt.block_on(setup());
            let start = Instant::now();
            rt.block_on(routine(state));
            start.elapsed()
        };
        self.benches
            .push((id.to_string(), Workload::Batched(Box::new(call))));
        self
    }

    /// Entry point — call last. Parses argv: `--calibrate <secs>` writes the
    /// manifest, no args runs the pinned fixed-iteration sweep.
    pub fn run(self) {
        run_harness(self);
    }
}

/// Workspace-root manifest path: `<crate_manifest_dir>/../../bench-iters.txt`.
///
/// Every crate lives at `<workspace>/crates/<name>`, so two levels up is the
/// workspace root — a single shared manifest across all bench binaries of
/// that workspace.
fn manifest_path(crate_manifest_dir: &str) -> PathBuf {
    PathBuf::from(crate_manifest_dir)
        .join("..")
        .join("..")
        .join("bench-iters.txt")
}

/// Parse the manifest: `key = N` per line, `#` comments and blanks skipped.
fn load_manifest(path: &Path) -> BTreeMap<String, u64> {
    let mut map = BTreeMap::new();
    let Ok(text) = fs::read_to_string(path) else {
        return map;
    };
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            if let Ok(n) = v.trim().parse::<u64>() {
                map.insert(k.trim().to_string(), n);
            }
        }
    }
    map
}

/// Rewrite the manifest sorted, with a hand-edit header.
fn save_manifest(path: &Path, map: &BTreeMap<String, u64>) {
    let mut out = String::new();
    out.push_str("# Fixed-iteration bench manifest (bench-scale-tool).\n");
    out.push_str("# Format: <bin>::<id> = <iterations>\n");
    out.push_str("# Recalibrate: cargo bench -p <crate> --bench <bin> -- --calibrate <secs>\n");
    out.push_str(
        "# Counts are STATIC across runs so run wall-time is a comparable speed signal.\n",
    );
    out.push_str("# Hand-edit an N to pin/nudge it; delete a line to force recalibration.\n\n");
    for (k, v) in map {
        out.push_str(&format!("{k} = {v}\n"));
    }
    if let Err(e) = fs::write(path, out) {
        eprintln!("!! failed to write manifest {}: {e}", path.display());
    }
}

/// Count how many iterations of `w` run within `dur` (after a brief
/// warm-up). [`Workload::Simple`] is bulk-timed in batches — the
/// per-iteration `Instant::now()` cost never touches it. [`Workload::Batched`]
/// must call the closure once per iteration (it interleaves untimed setup
/// with timed measurement internally), so its wall-clock check happens
/// every iteration.
fn calibrate_one(w: &mut Workload, dur: Duration) -> u64 {
    match w {
        Workload::Simple(f) => {
            let warm = Duration::from_millis(50).min(dur / 4);
            let warm_end = Instant::now() + warm;
            while Instant::now() < warm_end {
                f();
            }
            let batch = 64u64;
            let start = Instant::now();
            let mut n = 0u64;
            loop {
                for _ in 0..batch {
                    f();
                }
                n += batch;
                if start.elapsed() >= dur {
                    break;
                }
            }
            n
        }
        Workload::Batched(f) => {
            let warm = Duration::from_millis(50).min(dur / 4);
            let warm_end = Instant::now() + warm;
            while Instant::now() < warm_end {
                f();
            }
            let start = Instant::now();
            let mut n = 0u64;
            while start.elapsed() < dur {
                f();
                n += 1;
            }
            n.max(1)
        }
    }
}

/// Run `w` for exactly `n` iterations (after a small untimed warm-up) and
/// return the routine-only elapsed time — for [`Workload::Simple`] that is
/// the whole bulk-timed loop; for [`Workload::Batched`] it is the sum of
/// each iteration's own (setup-excluded) [`Duration`].
fn run_fixed(w: &mut Workload, n: u64) -> Duration {
    let warm = (n / 100).clamp(1, 1000);
    match w {
        Workload::Simple(f) => {
            for _ in 0..warm {
                f();
            }
            let start = Instant::now();
            for _ in 0..n {
                f();
            }
            start.elapsed()
        }
        Workload::Batched(f) => {
            for _ in 0..warm {
                f();
            }
            let mut total = Duration::ZERO;
            for _ in 0..n {
                total += f();
            }
            total
        }
    }
}

/// Resolve the global scale factor applied to every manifest N at run time.
///
/// Checks `--scale <factor>` in argv first, then the `BENCH_SCALE` env var,
/// defaulting to `1.0` (full calibrated count) if neither is set. This
/// NEVER touches the manifest file — it's a run-time view, not a
/// destructive rewrite, so recalibration is never required just to try a
/// different scale. `factor <= 0` is rejected (falls back to `1.0`) since a
/// zero-or-negative iteration count is meaningless.
fn resolve_scale(args: &[String]) -> f64 {
    let from_arg = args
        .iter()
        .position(|a| a == "--scale")
        .and_then(|i| args.get(i + 1))
        .and_then(|s| s.parse::<f64>().ok());
    let from_env = std::env::var("BENCH_SCALE")
        .ok()
        .and_then(|s| s.parse::<f64>().ok());
    let factor = from_arg.or(from_env).unwrap_or(1.0);
    if factor > 0.0 {
        factor
    } else {
        1.0
    }
}

fn run_harness(mut h: Harness) {
    let args: Vec<String> = std::env::args().collect();
    let calibrate_secs = args
        .iter()
        .position(|a| a == "--calibrate")
        .and_then(|i| args.get(i + 1))
        .and_then(|s| s.parse::<f64>().ok());

    let path = manifest_path(&h.manifest_dir);
    let mut manifest = load_manifest(&path);

    if let Some(secs) = calibrate_secs {
        println!("== calibrate `{}` @ {secs}s/workload ==", h.bin);
        for (id, w) in h.benches.iter_mut() {
            let key = format!("{}::{}", h.bin, id);
            let n = calibrate_one(w, Duration::from_secs_f64(secs));
            println!("  {key} -> {n} iters");
            manifest.insert(key, n);
        }
        save_manifest(&path, &manifest);
        println!("== manifest written: {} ==", path.display());
        return;
    }

    // Fixed-iteration run, uniformly scaled by `resolve_scale` — every
    // workload's manifest N is multiplied by the SAME factor, so relative
    // proportions between workloads are preserved; only the total sweep
    // time moves. `--scale 0.1` / `BENCH_SCALE=0.1` gives a ~10× faster,
    // still-comparable-across-runs sweep for a quick day-to-day check;
    // `1.0` (default) is the full calibrated signal.
    let scale = resolve_scale(&args);
    println!("== run `{}` (fixed iterations, scale={scale:.3}) ==", h.bin);
    let mut grand_ns = 0f64;
    let mut missing = Vec::new();
    let run_start = Instant::now();
    for (id, w) in h.benches.iter_mut() {
        let key = format!("{}::{}", h.bin, id);
        let Some(&base_n) = manifest.get(&key) else {
            missing.push(key);
            continue;
        };
        let n = ((base_n as f64) * scale).round().max(1.0) as u64;
        let elapsed = run_fixed(w, n);
        let ns_per = elapsed.as_nanos() as f64 / n as f64;
        grand_ns += ns_per;
        println!(
            "  {id:<44} {n:>13} iters {:>11.3} ms {ns_per:>11.2} ns/op",
            elapsed.as_secs_f64() * 1e3
        );
    }
    let wall = run_start.elapsed();
    println!("  {:-<90}", "");
    println!(
        "  `{}` wall {:.3}s   SUM(ns/op) = {grand_ns:.1}",
        h.bin,
        wall.as_secs_f64()
    );
    if !missing.is_empty() {
        eprintln!(
            "!! {} workload(s) missing from manifest — calibrate first:",
            missing.len()
        );
        for m in &missing {
            eprintln!("     {m}");
        }
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests;
