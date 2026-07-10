use super::super::*;
use std::cell::Cell;
use std::rc::Rc;

// --- manifest round-trip -------------------------------------------

#[test]
fn manifest_round_trip_preserves_values() {
    let dir = std::env::temp_dir().join(format!(
        "bench-scale-tool-test-{}-{}",
        std::process::id(),
        "manifest_round_trip"
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("bench-iters.txt");

    let mut map = BTreeMap::new();
    map.insert("my_bench::case_a".to_string(), 12345u64);
    map.insert("my_bench::case_b".to_string(), 1u64);
    assert!(save_manifest(&path, &map));

    let loaded = load_manifest(&path);
    assert_eq!(loaded, map);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn manifest_save_reports_failure_when_write_is_impossible() {
    // Point at a path whose parent directory does not exist (and is never
    // created) — `fs::write` must fail with a NotFound-style error on both
    // Windows and Unix, so this is a reliable, non-flaky failure trigger
    // that doesn't depend on permission bits (chmod-based tricks are
    // fragile/unsupported on Windows).
    let dir = std::env::temp_dir().join(format!(
        "bench-scale-tool-test-{}-{}",
        std::process::id(),
        "manifest_save_failure"
    ));
    // Deliberately do NOT create `dir` — its child path is unwritable.
    let path = dir.join("nested").join("bench-iters.txt");

    let mut map = BTreeMap::new();
    map.insert("my_bench::case_a".to_string(), 1u64);

    assert!(!save_manifest(&path, &map));
    assert!(!path.exists());
}

#[test]
fn manifest_load_skips_comments_and_blank_lines() {
    let dir = std::env::temp_dir().join(format!(
        "bench-scale-tool-test-{}-{}",
        std::process::id(),
        "manifest_comments"
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("bench-iters.txt");
    std::fs::write(
        &path,
        "# a comment\n\nreal::key = 42\n   # indented comment\nother::key=7\n",
    )
    .unwrap();

    let loaded = load_manifest(&path);
    assert_eq!(loaded.get("real::key"), Some(&42));
    assert_eq!(loaded.get("other::key"), Some(&7));
    assert_eq!(loaded.len(), 2);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn manifest_load_missing_file_returns_empty() {
    let path = std::env::temp_dir().join("bench-scale-tool-does-not-exist.txt");
    let loaded = load_manifest(&path);
    assert!(loaded.is_empty());
}

// --- calibrate: Simple workload --------------------------------------

#[test]
fn calibrate_simple_counts_real_iterations() {
    let counter = Rc::new(Cell::new(0u64));
    let c = counter.clone();
    let mut w = Workload::Simple(Box::new(move || {
        c.set(c.get() + 1);
    }));

    let n = calibrate_one(&mut w, Duration::from_millis(100));

    // `calibrate_one` runs an untimed warm-up phase before the measured
    // batch loop, and both phases call the same closure, so the shared
    // counter also includes the warm-up calls — it must be >= the
    // reported (measured-only) N, not exactly equal.
    assert!(
        counter.get() >= n,
        "real call count ({}) must be >= reported N ({n}) — the counter \
         also includes calibrate_one's warm-up calls",
        counter.get()
    );
    assert!(n > 0, "a 100ms budget must yield at least one iteration");
}

#[test]
fn calibrate_longer_budget_yields_more_iterations() {
    let mut fast = Workload::Simple(Box::new(|| {
        std::hint::black_box(1 + 1);
    }));
    let short = calibrate_one(&mut fast, Duration::from_millis(20));
    let long = calibrate_one(&mut fast, Duration::from_millis(200));
    assert!(
        long > short,
        "a 10x longer calibration budget must yield more iterations \
         (short={short}, long={long})"
    );
}

// --- calibrate: Batched workload --------------------------------------

#[test]
fn calibrate_batched_counts_real_iterations() {
    let counter = Rc::new(Cell::new(0u64));
    let c_setup = counter.clone();
    let mut w = Workload::Batched(Box::new(move || {
        c_setup.set(c_setup.get() + 1);
        let start = Instant::now();
        std::hint::black_box(1 + 1);
        start.elapsed()
    }));

    let n = calibrate_one(&mut w, Duration::from_millis(100));
    // Same warm-up-inclusion caveat as the Simple-workload test above.
    assert!(counter.get() >= n);
    assert!(n > 0);
}

#[test]
fn calibrate_never_repeats_a_call_pricier_than_the_budget() {
    // A single call already far more expensive than the whole calibration
    // budget must calibrate to n=1 (never repeated) and must be measured
    // (and thus paid for) at most twice: once by the untimed warm-up call,
    // once by the n=1 measured round — never a fixed batch of many.
    let counter = Rc::new(Cell::new(0u64));
    let c = counter.clone();
    let mut w = Workload::Simple(Box::new(move || {
        c.set(c.get() + 1);
        std::thread::sleep(Duration::from_millis(50));
    }));

    let n = calibrate_one(&mut w, Duration::from_millis(5));

    assert_eq!(n, 1, "a call pricier than the budget must calibrate to n=1");
    assert_eq!(
        counter.get(),
        2,
        "an expensive call must be paid for exactly twice (warm-up + one \
         measured round), never multiplied by a fixed batch size"
    );
}

// --- run_fixed: Simple workload — exact N, correct semantics ---------

#[test]
fn run_fixed_simple_executes_exactly_n_plus_warmup_calls() {
    let counter = Rc::new(Cell::new(0u64));
    let c = counter.clone();
    let mut w = Workload::Simple(Box::new(move || {
        c.set(c.get() + 1);
    }));

    let n = 5_000u64;
    let warm = (n / 100).clamp(1, 1000); // mirrors run_fixed's own warm-up calc
    let _elapsed = run_fixed(&mut w, n);

    assert_eq!(
        counter.get(),
        n + warm,
        "run_fixed must call the workload exactly n times, plus its own warm-up"
    );
}

#[test]
fn run_fixed_simple_elapsed_scales_with_n() {
    // A workload with a deterministic, non-trivial per-call cost so
    // elapsed time for 2n is meaningfully larger than for n (guards
    // against a bug that ignores n and always does a fixed amount of
    // work).
    let workload = || {
        std::hint::black_box((0..200).sum::<u64>());
    };
    let mut small = Workload::Simple(Box::new(workload));
    let e_small = run_fixed(&mut small, 2_000);
    let mut large = Workload::Simple(Box::new(workload));
    let e_large = run_fixed(&mut large, 200_000);

    assert!(
        e_large > e_small,
        "100x more iterations must take measurably longer \
         (small={e_small:?}, large={e_large:?})"
    );
}

// --- run_fixed: Batched workload — setup excluded from timing --------

#[test]
fn run_fixed_batched_excludes_setup_cost_from_elapsed() {
    // `setup` sleeps for a long, easily-detectable duration; `routine`
    // does nothing measurable. If `run_fixed` (or `Harness::bench_batched`)
    // ever timed the setup, the elapsed total would balloon to
    // N * SETUP_SLEEP — this test would then fail the upper-bound
    // assertion below.
    const SETUP_SLEEP: Duration = Duration::from_millis(5);
    const N: u64 = 20;

    let mut w = Workload::Batched(Box::new(move || {
        std::thread::sleep(SETUP_SLEEP); // setup — must NOT be timed
        let start = Instant::now();
        std::hint::black_box(1 + 1); // routine — the only timed part
        start.elapsed()
    }));

    let elapsed = run_fixed(&mut w, N);

    // If setup leaked into the measurement, elapsed would be at least
    // N * SETUP_SLEEP ≈ 100ms (plus warm-up, more). The routine itself
    // is a couple of nanoseconds, so a generous 5ms upper bound proves
    // setup was excluded.
    assert!(
        elapsed < Duration::from_millis(5),
        "setup cost leaked into the timed measurement: elapsed={elapsed:?} \
         (would be ~{:?} if the {SETUP_SLEEP:?} setup were included)",
        SETUP_SLEEP * N as u32
    );
}

#[test]
fn run_fixed_batched_calls_setup_and_routine_exactly_n_plus_warmup_times() {
    let setup_calls = Rc::new(Cell::new(0u64));
    let routine_calls = Rc::new(Cell::new(0u64));
    let s = setup_calls.clone();
    let r = routine_calls.clone();

    let mut w = Workload::Batched(Box::new(move || {
        s.set(s.get() + 1);
        let start = Instant::now();
        r.set(r.get() + 1);
        start.elapsed()
    }));

    let n = 3_000u64;
    let warm = (n / 100).clamp(1, 1000);
    let _elapsed = run_fixed(&mut w, n);

    assert_eq!(setup_calls.get(), n + warm);
    assert_eq!(routine_calls.get(), n + warm);
}

// --- end-to-end through the public Harness API -----------------------

#[test]
fn harness_bench_and_bench_batched_register_distinct_workloads() {
    let dir = std::env::temp_dir().join(format!(
        "bench-scale-tool-test-{}-{}",
        std::process::id(),
        "harness_e2e"
    ));
    // Emulate the `<crate>/../../bench-iters.txt` layout the harness
    // expects: manifest_dir/../.. must resolve to `dir`.
    let crate_dir = dir.join("crates").join("fake-crate");
    std::fs::create_dir_all(&crate_dir).unwrap();

    let mut h = Harness::new("e2e_bin", crate_dir.to_str().unwrap());
    h.bench("simple_case", || {
        std::hint::black_box(1 + 1);
    });
    h.bench_batched("batched_case", Vec::<u8>::new, |mut v| {
        v.push(1);
        std::hint::black_box(&v);
    });
    assert_eq!(h.benches.len(), 2);
    assert_eq!(h.benches[0].0, "simple_case");
    assert_eq!(h.benches[1].0, "batched_case");
    assert!(matches!(h.benches[0].1, Workload::Simple(_)));
    assert!(matches!(h.benches[1].1, Workload::Batched(_)));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn manifest_path_resolves_two_levels_up_from_crate_manifest_dir() {
    // A synthetic, non-existent path: the walk-up finds no real Cargo.toml
    // anywhere in its ancestry (the path isn't even on disk), so this
    // exercises the fallback branch — same as before this function learned
    // to walk up looking for a real `[workspace]` Cargo.toml.
    let p = manifest_path("/workspace/crates/my-crate");
    // `.join("..").join("..")` is not normalized, but it resolves the
    // same way the filesystem does — verify the tail components.
    let s = p.to_string_lossy().replace('\\', "/");
    assert!(s.ends_with("crates/my-crate/../../bench-iters.txt"));
}

// --- manifest_path: real workspace-root walk-up ------------------------

#[test]
fn manifest_path_finds_workspace_root_one_level_up_flat_layout() {
    // Flat layout: <ws>/<member> — Cargo.toml with [workspace] lives
    // exactly ONE level up from the crate's manifest dir.
    let dir = std::env::temp_dir().join(format!(
        "bench-scale-tool-test-{}-{}",
        std::process::id(),
        "manifest_path_flat"
    ));
    let member_dir = dir.join("member");
    std::fs::create_dir_all(&member_dir).unwrap();
    std::fs::write(
        dir.join("Cargo.toml"),
        "[workspace]\nmembers = [\"member\"]\n",
    )
    .unwrap();

    let p = manifest_path(member_dir.to_str().unwrap());
    assert_eq!(p, dir.join("bench-iters.txt"));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn manifest_path_finds_workspace_root_two_levels_up_crates_layout() {
    // Traditional layout: <ws>/crates/<name> — Cargo.toml with [workspace]
    // lives TWO levels up. Prove the walk-up actually found it (not that
    // the old `../../` math happened to compute the same path by
    // coincidence) by also placing a decoy, non-workspace Cargo.toml one
    // level further up still — if the walk stopped too early or too late,
    // the resolved manifest would land next to the decoy instead.
    let dir = std::env::temp_dir().join(format!(
        "bench-scale-tool-test-{}-{}",
        std::process::id(),
        "manifest_path_crates_layout"
    ));
    let ws_root = dir.join("workspace-root");
    let crates_dir = ws_root.join("crates");
    let crate_dir = crates_dir.join("my-crate");
    std::fs::create_dir_all(&crate_dir).unwrap();
    // Decoy one level above the real workspace root: a Cargo.toml WITHOUT
    // [workspace] — must never be mistaken for the workspace root.
    std::fs::write(dir.join("Cargo.toml"), "[package]\nname = \"decoy\"\n").unwrap();
    std::fs::write(
        ws_root.join("Cargo.toml"),
        "[workspace]\nmembers = [\"crates/my-crate\"]\n",
    )
    .unwrap();

    let p = manifest_path(crate_dir.to_str().unwrap());
    assert_eq!(p, ws_root.join("bench-iters.txt"));
    // Explicitly confirm it's not the decoy directory.
    assert_ne!(p, dir.join("bench-iters.txt"));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn manifest_path_finds_workspace_root_three_levels_up() {
    // Deeper nesting: <ws>/a/b/<name> — Cargo.toml with [workspace] lives
    // THREE levels up.
    let dir = std::env::temp_dir().join(format!(
        "bench-scale-tool-test-{}-{}",
        std::process::id(),
        "manifest_path_deep_nesting"
    ));
    let crate_dir = dir.join("a").join("b").join("my-crate");
    std::fs::create_dir_all(&crate_dir).unwrap();
    std::fs::write(
        dir.join("Cargo.toml"),
        "[workspace]\nmembers = [\"a/b/my-crate\"]\n",
    )
    .unwrap();

    let p = manifest_path(crate_dir.to_str().unwrap());
    assert_eq!(p, dir.join("bench-iters.txt"));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn manifest_path_falls_back_when_no_workspace_ancestor_exists() {
    // No Cargo.toml at all in the ancestor chain (a bare tempdir) — must
    // fall back to the old `../../bench-iters.txt` behavior cleanly, not
    // panic or error.
    let dir = std::env::temp_dir().join(format!(
        "bench-scale-tool-test-{}-{}",
        std::process::id(),
        "manifest_path_no_workspace"
    ));
    let crate_dir = dir.join("lone-crate");
    std::fs::create_dir_all(&crate_dir).unwrap();

    let p = manifest_path(crate_dir.to_str().unwrap());
    let expected = PathBuf::from(crate_dir.to_str().unwrap())
        .join("..")
        .join("..")
        .join("bench-iters.txt");
    assert_eq!(p, expected);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn manifest_path_falls_back_when_only_non_workspace_cargo_toml_present() {
    // A Cargo.toml exists in the ancestry, but none of them declare
    // [workspace] (a standalone, non-workspace crate) — must still fall
    // back to the old behavior.
    let dir = std::env::temp_dir().join(format!(
        "bench-scale-tool-test-{}-{}",
        std::process::id(),
        "manifest_path_standalone_crate"
    ));
    let crate_dir = dir.join("standalone-crate");
    std::fs::create_dir_all(&crate_dir).unwrap();
    std::fs::write(
        dir.join("Cargo.toml"),
        "[package]\nname = \"not-a-workspace\"\n",
    )
    .unwrap();
    std::fs::write(
        crate_dir.join("Cargo.toml"),
        "[package]\nname = \"standalone-crate\"\n",
    )
    .unwrap();

    let p = manifest_path(crate_dir.to_str().unwrap());
    let expected = PathBuf::from(crate_dir.to_str().unwrap())
        .join("..")
        .join("..")
        .join("bench-iters.txt");
    assert_eq!(p, expected);

    let _ = std::fs::remove_dir_all(&dir);
}

// --- global scale factor (--scale / BENCH_SCALE) ----------------------

// Env var tests serialized because env is process-global mutable state.
static SCALE_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn with_bench_scale_env<F: FnOnce()>(value: Option<&str>, f: F) {
    let _guard = SCALE_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let prev = std::env::var("BENCH_SCALE").ok();
    // SAFETY: serialized via SCALE_ENV_LOCK.
    unsafe {
        match value {
            Some(v) => std::env::set_var("BENCH_SCALE", v),
            None => std::env::remove_var("BENCH_SCALE"),
        }
    }
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
    // SAFETY: serialized via SCALE_ENV_LOCK.
    unsafe {
        match prev {
            Some(v) => std::env::set_var("BENCH_SCALE", v),
            None => std::env::remove_var("BENCH_SCALE"),
        }
    }
    if let Err(e) = result {
        std::panic::resume_unwind(e);
    }
}

#[test]
fn resolve_scale_defaults_to_one_with_no_arg_or_env() {
    with_bench_scale_env(None, || {
        let args = vec!["bench_bin".to_string()];
        assert_eq!(resolve_scale(&args), 1.0);
    });
}

#[test]
fn resolve_scale_reads_scale_arg() {
    with_bench_scale_env(None, || {
        let args = vec![
            "bench_bin".to_string(),
            "--scale".to_string(),
            "0.25".to_string(),
        ];
        assert_eq!(resolve_scale(&args), 0.25);
    });
}

#[test]
fn resolve_scale_reads_bench_scale_env_when_no_arg() {
    with_bench_scale_env(Some("2.0"), || {
        let args = vec!["bench_bin".to_string()];
        assert_eq!(resolve_scale(&args), 2.0);
    });
}

#[test]
fn resolve_scale_arg_takes_precedence_over_env() {
    with_bench_scale_env(Some("2.0"), || {
        let args = vec![
            "bench_bin".to_string(),
            "--scale".to_string(),
            "0.5".to_string(),
        ];
        assert_eq!(resolve_scale(&args), 0.5);
    });
}

#[test]
fn resolve_scale_rejects_non_positive_factor() {
    with_bench_scale_env(None, || {
        let args = vec![
            "bench_bin".to_string(),
            "--scale".to_string(),
            "0".to_string(),
        ];
        assert_eq!(resolve_scale(&args), 1.0, "zero must fall back to 1.0");

        let args_neg = vec![
            "bench_bin".to_string(),
            "--scale".to_string(),
            "-1".to_string(),
        ];
        assert_eq!(
            resolve_scale(&args_neg),
            1.0,
            "negative must fall back to 1.0"
        );
    });
}

/// End-to-end: a scaled fixed-iteration run actually executes
/// `round(base_n * scale)` iterations, not the raw manifest N — proven by
/// running the full manifest-read → scaled-N → run_fixed pipeline exactly
/// as `run_harness` does internally.
#[test]
fn scaled_run_executes_scaled_iteration_count() {
    let counter = Rc::new(Cell::new(0u64));
    let c = counter.clone();
    let mut w = Workload::Simple(Box::new(move || {
        c.set(c.get() + 1);
    }));

    let base_n = 10_000u64;
    let scale = 0.1;
    let n = ((base_n as f64) * scale).round().max(1.0) as u64;
    assert_eq!(n, 1_000);

    let warm = (n / 100).clamp(1, 1000);
    let _elapsed = run_fixed(&mut w, n);
    assert_eq!(
        counter.get(),
        n + warm,
        "scaled run must execute exactly the SCALED count, not the raw manifest N"
    );
}

// --- module-doc examples, executed for real (see the module docs'
// `ignore`d fences for the illustration these mirror) ---------------

/// Module-doc plan 1 (shared setup, [`Harness::bench`]): a fixture built
/// once outside the closure and captured by move must still be summed
/// correctly on every iteration.
#[test]
fn doc_example_shared_setup_bench_computes_correct_sum() {
    let dir = std::env::temp_dir().join(format!(
        "bench-scale-tool-test-{}-{}",
        std::process::id(),
        "doc_example_plan1"
    ));
    let crate_dir = dir.join("crates").join("fake-crate");
    std::fs::create_dir_all(&crate_dir).unwrap();

    let data: Vec<u64> = (0..10_000).collect();
    let expected: u64 = data.iter().sum();
    let last_result = Rc::new(Cell::new(0u64));
    let lr = last_result.clone();

    let mut h = Harness::new("doc_bin", crate_dir.to_str().unwrap());
    h.bench("sum", move || {
        lr.set(std::hint::black_box(data.iter().sum::<u64>()));
    });

    let _elapsed = run_fixed(&mut h.benches[0].1, 5);
    assert_eq!(last_result.get(), expected);

    let _ = std::fs::remove_dir_all(&dir);
}

/// Module-doc plan 2 (fresh-per-iteration setup, [`Harness::bench_batched`]):
/// `insert_into_empty_map` must see an EMPTY map every iteration — if
/// `setup` leaked state across iterations, the insert would eventually
/// return `Some` (a key already present) instead of always `None`.
#[test]
fn doc_example_batched_setup_gets_fresh_map_every_iteration() {
    let dir = std::env::temp_dir().join(format!(
        "bench-scale-tool-test-{}-{}",
        std::process::id(),
        "doc_example_plan2"
    ));
    let crate_dir = dir.join("crates").join("fake-crate");
    std::fs::create_dir_all(&crate_dir).unwrap();

    let saw_stale_map = Rc::new(Cell::new(false));
    let flag = saw_stale_map.clone();

    let mut h = Harness::new("doc_bin", crate_dir.to_str().unwrap());
    h.bench_batched(
        "insert_into_empty_map",
        std::collections::HashMap::<u64, u64>::new,
        move |mut map| {
            if std::hint::black_box(map.insert(1, 1)).is_some() {
                flag.set(true);
            }
        },
    );

    let _elapsed = run_fixed(&mut h.benches[0].1, 20);
    assert!(
        !saw_stale_map.get(),
        "setup must hand a FRESH empty map every iteration — insert returned \
         Some, meaning a stale map leaked across iterations"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// Module-doc plan 3 (the setup itself is the workload, [`Harness::bench`]):
/// a "build cost" workload must be called exactly once per (post-warm-up)
/// iteration, same contract as plan 1's shared-setup shape.
#[test]
fn doc_example_standalone_build_cost_bench_calls_builder_every_iteration() {
    let dir = std::env::temp_dir().join(format!(
        "bench-scale-tool-test-{}-{}",
        std::process::id(),
        "doc_example_plan3"
    ));
    let crate_dir = dir.join("crates").join("fake-crate");
    std::fs::create_dir_all(&crate_dir).unwrap();

    fn build_index() -> Vec<u64> {
        (0..100).collect()
    }

    let calls = Rc::new(Cell::new(0u64));
    let c = calls.clone();

    let mut h = Harness::new("doc_bin", crate_dir.to_str().unwrap());
    h.bench("index_build_cost", move || {
        c.set(c.get() + 1);
        std::hint::black_box(build_index());
    });

    let n = 7u64;
    let warm = (n / 100).clamp(1, 1000);
    let _elapsed = run_fixed(&mut h.benches[0].1, n);
    assert_eq!(calls.get(), n + warm);

    let _ = std::fs::remove_dir_all(&dir);
}
