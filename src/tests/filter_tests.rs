//! Tests for the workload substring filter (`Harness::run`'s positional
//! argument) — the "optimize one workload" selector.

use super::super::*;

fn args(tokens: &[&str]) -> Vec<String> {
    // argv[0] is always the executable path; the harness skips it.
    std::iter::once("bench-exe")
        .chain(tokens.iter().copied())
        .map(str::to_string)
        .collect()
}

#[test]
fn resolve_filter_none_when_only_flags() {
    assert_eq!(resolve_filter(&args(&["--calibrate", "1"])), None);
    assert_eq!(resolve_filter(&args(&["--scale", "0.1"])), None);
    assert_eq!(resolve_filter(&args(&[])), None);
}

#[test]
fn resolve_filter_picks_bare_positional() {
    assert_eq!(resolve_filter(&args(&["new"])).as_deref(), Some("new"));
}

#[test]
fn resolve_filter_skips_flag_values_regardless_of_order() {
    // `--scale 0.5 new` and `new --scale 0.5` both resolve to "new".
    assert_eq!(
        resolve_filter(&args(&["--scale", "0.5", "new"])).as_deref(),
        Some("new")
    );
    assert_eq!(
        resolve_filter(&args(&["--calibrate", "2", "insert"])).as_deref(),
        Some("insert")
    );
}

#[test]
fn resolve_filter_ignores_unknown_dash_tokens() {
    // A `-`-prefixed token cargo might inject is never mistaken for a filter.
    assert_eq!(
        resolve_filter(&args(&["--bench", "sum"])).as_deref(),
        Some("sum")
    );
}

#[test]
fn workload_matches_no_filter_accepts_everything() {
    assert!(workload_matches("bin::a", "a", None));
}

#[test]
fn workload_matches_on_both_key_and_id() {
    // Bare id substring.
    assert!(workload_matches(
        "record_id::record_id_single/new",
        "record_id_single/new",
        Some("new")
    ));
    // Fully-qualified key substring.
    assert!(workload_matches(
        "record_id::record_id_single/new",
        "record_id_single/new",
        Some("record_id::record_id_single")
    ));
    // Non-match.
    assert!(!workload_matches(
        "record_id::record_id_single/new",
        "record_id_single/new",
        Some("push")
    ));
}
