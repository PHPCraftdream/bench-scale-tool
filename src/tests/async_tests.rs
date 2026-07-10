use super::super::*;
use std::cell::Cell;
use std::rc::Rc;

/// `bench_async` reuses `Workload::Simple` under the hood — an async
/// closure is called exactly N times by `run_fixed`/`calibrate_one`,
/// same as a sync one.
#[test]
fn bench_async_registers_as_simple_and_calls_the_future() {
    let dir = std::env::temp_dir().join(format!(
        "bench-scale-tool-test-{}-{}",
        std::process::id(),
        "async_simple"
    ));
    let crate_dir = dir.join("crates").join("fake-crate");
    std::fs::create_dir_all(&crate_dir).unwrap();

    let counter = Rc::new(Cell::new(0u64));
    let c = counter.clone();
    let mut h = Harness::new("e2e_async_bin", crate_dir.to_str().unwrap());
    h.bench_async("noop", move || {
        let c = c.clone();
        async move {
            c.set(c.get() + 1);
        }
    });

    assert_eq!(h.benches.len(), 1);
    assert!(matches!(h.benches[0].1, Workload::Simple(_)));

    let n = 25u64;
    let warm = (n / 100).clamp(1, 1000);
    let _elapsed = run_fixed(&mut h.benches[0].1, n);
    assert_eq!(counter.get(), n + warm);

    let _ = std::fs::remove_dir_all(&dir);
}

/// `bench_batched_async` — setup runs untimed, only routine timed, exactly
/// like the sync `run_fixed_batched_excludes_setup_cost_from_elapsed` test,
/// but through the async registration path (uses `tokio::time::sleep`
/// inside the setup future rather than a blocking `thread::sleep`, proving
/// the harness's `block_on` drives the future to completion before
/// starting the timed section).
#[test]
fn bench_batched_async_excludes_setup_cost_from_elapsed() {
    let dir = std::env::temp_dir().join(format!(
        "bench-scale-tool-test-{}-{}",
        std::process::id(),
        "async_batched_setup_excluded"
    ));
    let crate_dir = dir.join("crates").join("fake-crate");
    std::fs::create_dir_all(&crate_dir).unwrap();

    const SETUP_SLEEP: Duration = Duration::from_millis(5);
    const N: u64 = 10;

    let mut h = Harness::new("e2e_async_bin", crate_dir.to_str().unwrap());
    h.bench_batched_async(
        "sleep_then_noop",
        || async {
            tokio::time::sleep(SETUP_SLEEP).await; // setup — must NOT be timed
            0u64
        },
        |_state| async move {
            std::hint::black_box(1 + 1); // routine — the only timed part
        },
    );

    assert!(matches!(h.benches[0].1, Workload::Batched(_)));
    let elapsed = run_fixed(&mut h.benches[0].1, N);

    // If setup leaked into the measurement, elapsed would be at least
    // N * SETUP_SLEEP ≈ 50ms. The routine itself is a couple of
    // nanoseconds; a generous 10ms upper bound proves setup was excluded.
    assert!(
        elapsed < Duration::from_millis(10),
        "async setup cost leaked into the timed measurement: \
         elapsed={elapsed:?} (would be ~{:?} if the {SETUP_SLEEP:?} \
         setup were included)",
        SETUP_SLEEP * N as u32
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// Two async workloads registered on the same `Harness` share ONE runtime
/// (not one-runtime-per-bench) — proven by asserting the runtime is only
/// built once even though two benches register.
#[test]
fn async_benches_share_one_runtime() {
    let dir = std::env::temp_dir().join(format!(
        "bench-scale-tool-test-{}-{}",
        std::process::id(),
        "async_shared_runtime"
    ));
    let crate_dir = dir.join("crates").join("fake-crate");
    std::fs::create_dir_all(&crate_dir).unwrap();

    let mut h = Harness::new("e2e_async_bin", crate_dir.to_str().unwrap());
    assert!(h.runtime.is_none());
    h.bench_async("a", || async {});
    let rt_after_first = h.runtime.clone().unwrap();
    h.bench_async("b", || async {});
    let rt_after_second = h.runtime.clone().unwrap();

    assert!(
        Rc::ptr_eq(&rt_after_first, &rt_after_second),
        "the second async registration must reuse the SAME runtime, \
         not build a second one"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// End-to-end: calibrate an async workload for a short duration, then run
/// it with the calibrated count — the full public-API pipeline a real
/// bench binary exercises, exactly mirroring the sync `record_id.rs` proof
/// but for `bench_async`.
#[test]
fn async_calibrate_then_run_pipeline() {
    let dir = std::env::temp_dir().join(format!(
        "bench-scale-tool-test-{}-{}",
        std::process::id(),
        "async_e2e_pipeline"
    ));
    let crate_dir = dir.join("crates").join("fake-crate");
    std::fs::create_dir_all(&crate_dir).unwrap();

    let mut h = Harness::new("e2e_async_bin", crate_dir.to_str().unwrap());
    h.bench_async("work", || async {
        std::hint::black_box(1u64 + 1);
    });

    let n = calibrate_one(&mut h.benches[0].1, Duration::from_millis(50));
    assert!(n > 0, "calibration of an async workload must yield N > 0");

    let elapsed = run_fixed(&mut h.benches[0].1, n);
    assert!(
        elapsed.as_nanos() > 0,
        "running the calibrated async workload must take measurable time"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

// --- module-doc async examples, executed for real (see the module docs'
// `ignore`d fence for the illustration these mirror) -----------------

/// Module-doc async plan 1 (shared setup, [`Harness::bench_async`]): the
/// whole future is timed and its result must be computed correctly on
/// every iteration.
#[test]
fn doc_example_async_shared_setup_fetch_computes_correct_value() {
    let dir = std::env::temp_dir().join(format!(
        "bench-scale-tool-test-{}-{}",
        std::process::id(),
        "doc_example_async_plan1"
    ));
    let crate_dir = dir.join("crates").join("fake-crate");
    std::fs::create_dir_all(&crate_dir).unwrap();

    async fn fetch(n: u64) -> u64 {
        n * 2
    }

    let last_result = Rc::new(Cell::new(0u64));
    let lr = last_result.clone();

    let mut h = Harness::new("doc_async_bin", crate_dir.to_str().unwrap());
    h.bench_async("fetch", move || {
        let lr = lr.clone();
        async move {
            lr.set(std::hint::black_box(fetch(42).await));
        }
    });

    let _elapsed = run_fixed(&mut h.benches[0].1, 5);
    assert_eq!(last_result.get(), 84);

    let _ = std::fs::remove_dir_all(&dir);
}

/// Module-doc async plan 2 (fresh-per-iteration setup,
/// [`Harness::bench_batched_async`]): `insert_after_async_open` must see an
/// EMPTY `Vec` every iteration — if async `setup` leaked state across
/// iterations, the vec's length would grow past 1 instead of staying
/// pinned at 1 after every push.
#[test]
fn doc_example_async_batched_setup_gets_fresh_vec_every_iteration() {
    let dir = std::env::temp_dir().join(format!(
        "bench-scale-tool-test-{}-{}",
        std::process::id(),
        "doc_example_async_plan2"
    ));
    let crate_dir = dir.join("crates").join("fake-crate");
    std::fs::create_dir_all(&crate_dir).unwrap();

    let max_len = Rc::new(Cell::new(0usize));
    let m = max_len.clone();

    let mut h = Harness::new("doc_async_bin", crate_dir.to_str().unwrap());
    h.bench_batched_async(
        "insert_after_async_open",
        || async { Vec::<u64>::new() },
        move |mut v: Vec<u64>| {
            let m = m.clone();
            async move {
                v.push(std::hint::black_box(1));
                if v.len() > m.get() {
                    m.set(v.len());
                }
            }
        },
    );

    let _elapsed = run_fixed(&mut h.benches[0].1, 20);
    assert_eq!(
        max_len.get(),
        1,
        "setup must hand a FRESH empty Vec every iteration — length grew \
         past 1, meaning state leaked across iterations"
    );

    let _ = std::fs::remove_dir_all(&dir);
}
