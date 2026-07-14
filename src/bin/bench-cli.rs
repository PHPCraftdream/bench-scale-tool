//! Cross-platform bench management CLI for any workspace using
//! `bench-scale-tool`.
//!
//! A `cargo run` invocation works identically from cmd.exe, PowerShell, and
//! any POSIX shell — unlike a `.sh` script, which needs a bash-compatible
//! shell (Git Bash on Windows). Run it from anywhere inside the consuming
//! workspace; it walks up from the current directory to find the workspace
//! root (a `Cargo.toml` containing a `[workspace]` table with a `crates/`
//! subdirectory), then discovers every `[[bench]]` target from
//! `crates/*/Cargo.toml`.
//!
//! Usage (installed, e.g. `cargo install --path <bench-scale-tool checkout>`,
//! or via `cargo run --manifest-path <bench-scale-tool checkout>/Cargo.toml
//! --bin bench-cli --`):
//! ```text
//! bench-cli list
//! bench-cli calibrate <crate> <bench> [secs]
//! bench-cli calibrate-all [secs] [--force]
//! bench-cli run <crate> <bench> [mask] [-n N] [--scale s] [--keep-baseline]
//!                                 # optimize-loop: build ONE bench, run the
//!                                 # mask-matched workloads N times (default 1),
//!                                 # print best/median/mean + delta vs the last
//!                                 # run of that bench. `mask` is a workload-id
//!                                 # substring (a single name is the narrowest
//!                                 # mask); positional or via --only.
//! bench-cli sweep [scale]
//! bench-cli history [n]           # table of the last n sweeps (default 10)
//! bench-cli history-diff [n1] [n2] # per-workload ns/op delta between two
//!                                   # sweeps, indexed from the end (1 = most
//!                                   # recent). Default: last two sweeps.
//! bench-cli calibrate-to-budget [target_secs] [--force]  # probe -> scale ->
//!                                               # confirm so a plain
//!                                               # `sweep` (scale=1) takes
//!                                               # about target_secs total.
//!                                               # Default 60.
//! ```
//!
//! `calibrate-all` / `calibrate-to-budget` skip a target that already has
//! entries in `bench-iters.txt` (the manifest IS the checkpoint) — a run
//! killed partway through resumes where it left off on the next
//! invocation. A single bad bench target never aborts the whole pass:
//! every failure (calibration or sweep) is logged and collected, the pass
//! keeps going, and one summary `Err` lists every failure at the end. Pass
//! `--force` to recalibrate every target regardless of existing entries.
//!
//! # Recommendation: keep the full sweep around one minute
//!
//! Run `bench-cli calibrate-to-budget 60` once (and again whenever the
//! bench suite grows enough to drift far from that target). It runs the
//! probe -> measure -> recalibrate -> confirm cycle automatically: a short
//! probe calibration, a real sweep to measure actual wall time, a global
//! recalibration scaled to hit the target, and a final confirming sweep
//! (recorded to history). After that, a plain `sweep` with no `--scale`
//! stays close to one minute without anyone needing to remember a scale
//! factor — a fast enough loop to run before/after any perf change without
//! long unpredictable waits.
//!
//! `scale` (run/sweep) uniformly multiplies every workload's calibrated N —
//! e.g. 0.1 gives a ~10x faster sweep with proportionally scaled iteration
//! counts (ns/op stays a valid speed signal; only total wall time moves).
//! Default 1.0 (full calibrated count). Never rewrites bench-iters.txt.
//!
//! Every `sweep` appends one record to `bench-history.log` (workspace root,
//! plain-text, one sweep per line-group — see [`append_history`]) with a
//! timestamp, the current git commit (if available), the scale used, and
//! every workload's `ns/op`. `history` / `history-diff` read that log to
//! render tables and before/after comparisons — this is the "did it get
//! faster or slower over time" tool; charts over this same log are a
//! natural follow-up once there's enough history to make one useful.
//!
//! `CARGO_TARGET_DIR`, if already set in the environment, is passed through
//! unchanged to every `cargo bench` invocation (useful for the dedicated
//! bench target-dir convention some workspaces use to avoid invalidating
//! their debug/test incremental cache) — this tool never sets or overrides
//! it itself, to stay workspace-layout-agnostic.

use std::collections::BTreeMap;
use std::env;
use std::fs::OpenOptions;
use std::io::Write as IoWrite;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

/// Progress log for the long multi-target commands (`calibrate-all`,
/// `sweep`, `calibrate-to-budget`). Every milestone line goes to stdout AND
/// this file, flushed immediately after each write — so progress is always
/// inspectable on disk (`tail -f bench-run.log`, or a plain `Read`) even
/// when the caller's stdout is piped through something that buffers until
/// EOF (`| tail`, a captured background-task output file, etc.). Opened
/// fresh (truncated) at the start of each such command — it's a per-run
/// progress log, not a history (that's `bench-history.log`).
const RUN_LOG_FILE: &str = "bench-run.log";

struct RunLog {
    file: Option<std::fs::File>,
}

impl RunLog {
    fn open(repo_root: &Path) -> Self {
        let path = repo_root.join(RUN_LOG_FILE);
        let file = match OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&path)
        {
            Ok(f) => Some(f),
            Err(e) => {
                eprintln!(
                    "!! could not open {} for progress logging: {e} (continuing without it)",
                    path.display()
                );
                None
            }
        };
        RunLog { file }
    }

    /// Print a line to stdout and append it (flushed) to the run log.
    fn log(&mut self, msg: &str) {
        println!("{msg}");
        if let Some(f) = self.file.as_mut() {
            let _ = writeln!(f, "{msg}");
            let _ = f.flush();
        }
    }
}

struct Target {
    crate_name: String,
    bench_name: String,
}

/// One completed sweep, as recorded in `bench-history.log`.
struct SweepRecord {
    ts_epoch_secs: u64,
    commit: String,
    scale: f64,
    wall_secs: f64,
    /// `"<bin>::<id>"` -> `ns/op`, in the order first seen in the log line.
    workloads: Vec<(String, f64)>,
}

fn main() -> ExitCode {
    let repo_root = match find_workspace_root() {
        Ok(p) => p,
        Err(e) => {
            eprintln!("!! {e}");
            return ExitCode::FAILURE;
        }
    };

    let args: Vec<String> = env::args().skip(1).collect();
    let Some(cmd) = args.first() else {
        print_usage();
        return ExitCode::FAILURE;
    };

    let result = match cmd.as_str() {
        "list" => cmd_list(&repo_root),
        "calibrate" => cmd_calibrate(&repo_root, &args[1..]),
        "calibrate-all" => cmd_calibrate_all(&repo_root, &args[1..]),
        "run" => cmd_run(&repo_root, &args[1..]),
        "sweep" => cmd_sweep(&repo_root, &args[1..]),
        "history" => cmd_history(&repo_root, &args[1..]),
        "history-diff" => cmd_history_diff(&repo_root, &args[1..]),
        "calibrate-to-budget" => cmd_calibrate_to_budget(&repo_root, &args[1..]),
        _ => {
            print_usage();
            return ExitCode::FAILURE;
        }
    };

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("!! {e}");
            ExitCode::FAILURE
        }
    }
}

fn print_usage() {
    eprintln!(
        "usage: bench-cli {{list|calibrate <crate> <bench> [secs]|calibrate-all [secs] [--force]|\
         run <crate> <bench> [mask] [-n N] [--scale s] [--keep-baseline]|\
         sweep [scale]|history [n]|history-diff [n1] [n2]|\
         calibrate-to-budget [target_secs] [--force]}}\n\
         run  — optimize-loop: build ONE bench, run the mask-matched workloads N times \
         (-n/--repeat, default 1), print best/median/mean + delta vs the last run of that \
         bench. `mask` is a workload-id substring (a single name is the narrowest mask); pass \
         it positionally or via --only. --keep-baseline diffs without overwriting the baseline.\n\
         --force recalibrates every target even if bench-iters.txt already has entries for it \
         (default: skip already-calibrated targets — resume-friendly after a killed run)."
    );
}

/// Walk up from the current working directory to the nearest ancestor
/// `Cargo.toml` that declares a `[workspace]` table. Layout-agnostic — the
/// traditional `<workspace>/crates/<name>`, a flat `<workspace>/<member>`,
/// or deeper nesting all resolve here; [`discover_targets`] then finds the
/// bench targets wherever the members live. Works regardless of which
/// subdirectory of the consuming repo the tool is invoked from.
fn find_workspace_root() -> Result<PathBuf, String> {
    let mut dir = env::current_dir().map_err(|e| format!("reading current dir: {e}"))?;
    loop {
        let manifest = dir.join("Cargo.toml");
        if manifest.is_file() {
            if let Ok(text) = std::fs::read_to_string(&manifest) {
                if text.contains("[workspace]") {
                    return Ok(dir);
                }
            }
        }
        if !dir.pop() {
            break;
        }
    }
    Err(
        "could not find a workspace root (a Cargo.toml with a [workspace] table) \
         above the current directory — run bench-cli from inside the target workspace"
            .to_string(),
    )
}

/// The `[package] name = "..."` value from a manifest's text, if present.
/// `cargo bench -p <name>` needs the PACKAGE name, which usually — but not
/// always — matches the directory name; prefer the explicit value and fall
/// back to the dir name only when absent.
fn parse_package_name(text: &str) -> Option<String> {
    let mut in_package = false;
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with('[') {
            in_package = t == "[package]";
            continue;
        }
        if in_package {
            if let Some(rest) = t.strip_prefix("name") {
                let rest = rest.trim_start().strip_prefix('=')?.trim();
                return rest
                    .strip_prefix('"')
                    .and_then(|s| s.strip_suffix('"'))
                    .map(str::to_string);
            }
        }
    }
    None
}

/// Scan a single crate directory's `Cargo.toml` for `[[bench]]` targets,
/// appending one [`Target`] per `[[bench]] name = "..."` found. A small
/// hand-rolled TOML-ish scan (no toml dep). No-op if the dir has no
/// manifest. `crate_name` comes from `[package] name` when present, else the
/// directory name.
fn scan_crate_dir(dir: &Path, out: &mut Vec<Target>) {
    let manifest = dir.join("Cargo.toml");
    let Ok(text) = std::fs::read_to_string(&manifest) else {
        return;
    };
    let crate_name = parse_package_name(&text).unwrap_or_else(|| {
        dir.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_string()
    });

    let lines: Vec<&str> = text.lines().collect();
    let mut i = 0;
    while i < lines.len() {
        if lines[i].trim() == "[[bench]]" {
            // Scan forward (bounded) for the `name = "..."` line that
            // belongs to this table.
            for line in lines.iter().skip(i + 1).take(5) {
                let trimmed = line.trim();
                if let Some(rest) = trimmed.strip_prefix("name") {
                    let rest = rest.trim_start();
                    if let Some(rest) = rest.strip_prefix('=') {
                        let rest = rest.trim();
                        if let Some(name) = rest.strip_prefix('"').and_then(|s| s.strip_suffix('"'))
                        {
                            out.push(Target {
                                crate_name: crate_name.clone(),
                                bench_name: name.to_string(),
                            });
                        }
                        break;
                    }
                }
                if trimmed.starts_with('[') {
                    break; // hit the next table before finding `name`.
                }
            }
        }
        i += 1;
    }
}

/// Discover every `(crate, bench-name)` pair across the workspace, layout-
/// agnostically: scans both `<root>/crates/*` (the traditional layout) and
/// `<root>/*` (flat-member layout), deduping so a member reachable by both
/// is listed once. `[[bench]]` targets are found via [`scan_crate_dir`].
fn discover_targets(repo_root: &Path) -> Result<Vec<Target>, String> {
    // Candidate member directories: direct children of the root, plus direct
    // children of `crates/` if it exists. Deduped and sorted for stable order.
    let mut candidate_dirs: Vec<PathBuf> = Vec::new();
    for base in [repo_root.to_path_buf(), repo_root.join("crates")] {
        let Ok(entries) = std::fs::read_dir(&base) else {
            continue;
        };
        for e in entries.filter_map(|e| e.ok()) {
            let p = e.path();
            if p.is_dir() {
                candidate_dirs.push(p);
            }
        }
    }
    candidate_dirs.sort();
    candidate_dirs.dedup();

    let mut out = Vec::new();
    for dir in &candidate_dirs {
        scan_crate_dir(dir, &mut out);
    }
    // Dedup targets by (crate, bench) — a member found via both `root/*` and
    // `root/crates/*` (impossible in practice, but cheap to guard) or two
    // manifests declaring the same bench name won't double-run.
    out.sort_by(|a, b| {
        (a.crate_name.as_str(), a.bench_name.as_str())
            .cmp(&(b.crate_name.as_str(), b.bench_name.as_str()))
    });
    out.dedup_by(|a, b| a.crate_name == b.crate_name && a.bench_name == b.bench_name);
    Ok(out)
}

fn cargo_bench(
    repo_root: &Path,
    crate_name: &str,
    bench_name: &str,
    extra: &[&str],
) -> Result<(), String> {
    let mut cmd = Command::new("cargo");
    cmd.current_dir(repo_root)
        .args(["bench", "-p", crate_name, "--bench", bench_name]);
    if !extra.is_empty() {
        cmd.arg("--");
        cmd.args(extra);
    }
    let status = cmd
        .status()
        .map_err(|e| format!("spawning cargo bench for {crate_name}::{bench_name}: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{crate_name}::{bench_name} exited with {status}"))
    }
}

/// Extract a top-level JSON string field's value from a single-line JSON
/// object, e.g. `json_str_field(line, "executable")` on
/// `{"executable":"C:\\a\\b.exe",...}` -> `Some("C:\\a\\b.exe")`. Hand-rolled
/// (no serde_json dependency, matching this crate's "no heavy deps"
/// philosophy) — cargo's `--message-format=json` output is one compact JSON
/// object per line with no embedded newlines, so a byte scan for the field's
/// `"key":"` marker plus a minimal backslash-escape unescape (`\\`, `\"`)
/// is sufficient. Assumes ASCII paths/values (true for this tool's inputs);
/// a non-ASCII byte is passed through as-is rather than mis-decoded.
fn json_str_field(line: &str, field: &str) -> Option<String> {
    let needle = format!("\"{field}\":\"");
    let start = line.find(&needle)? + needle.len();
    let bytes = line.as_bytes();
    let mut out = String::new();
    let mut i = start;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => return Some(out),
            b'\\' if i + 1 < bytes.len() => {
                out.push(bytes[i + 1] as char);
                i += 2;
            }
            b => {
                out.push(b as char);
                i += 1;
            }
        }
    }
    None
}

/// Build EVERY `[[bench]]` target across the workspace in ONE `cargo bench
/// --no-run` invocation, returning `bench_name -> executable path`. Used by
/// every multi-target command (`calibrate-all`, `sweep`,
/// `calibrate-to-budget`) so the hot per-target loop invokes the already-
/// built `.exe` directly instead of `cargo bench -p <crate> --bench <name>`
/// per target — cargo's own per-invocation freshness-check + linking
/// overhead (small but paid ~4x per target across calibrate-to-budget's
/// probe/probe-sweep/recalibrate/confirm phases) is paid once here instead
/// of up to `4 * targets.len()` times. Keyed by bench name alone (not
/// `(crate, bench)`) — `[[bench]] name` is assumed unique across the
/// workspace, same assumption `bench-iters.txt` keys already make.
fn build_all_benches(repo_root: &Path) -> Result<BTreeMap<String, PathBuf>, String> {
    let mut cmd = Command::new("cargo");
    cmd.current_dir(repo_root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .args([
            "bench",
            "--workspace",
            "--benches",
            "--no-run",
            "--message-format=json",
        ]);
    let output = cmd
        .output()
        .map_err(|e| format!("spawning cargo bench --no-run: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "cargo bench --workspace --benches --no-run failed: {}",
            output.status
        ));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut map = BTreeMap::new();
    for line in stdout.lines() {
        if !line.contains("\"reason\":\"compiler-artifact\"")
            || !line.contains("\"kind\":[\"bench\"]")
        {
            continue;
        }
        let Some(target_start) = line.find("\"target\":{") else {
            continue;
        };
        let Some(name) = json_str_field(&line[target_start..], "name") else {
            continue;
        };
        let Some(exe) = json_str_field(line, "executable") else {
            continue;
        };
        map.insert(name, PathBuf::from(exe));
    }
    Ok(map)
}

/// Build a SINGLE `[[bench]]` target and return its executable path — the
/// focused-`run` counterpart of [`build_all_benches`]. One
/// `cargo bench -p <crate> --bench <name> --no-run` invocation, so the
/// per-repeat optimize loop re-runs the already-built `.exe` directly with
/// no `cargo` freshness-check in the hot loop.
fn build_one_bench(
    repo_root: &Path,
    crate_name: &str,
    bench_name: &str,
) -> Result<PathBuf, String> {
    let mut cmd = Command::new("cargo");
    cmd.current_dir(repo_root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .args([
            "bench",
            "-p",
            crate_name,
            "--bench",
            bench_name,
            "--no-run",
            "--message-format=json",
        ]);
    let output = cmd.output().map_err(|e| {
        format!("spawning cargo bench --no-run for {crate_name}::{bench_name}: {e}")
    })?;
    if !output.status.success() {
        return Err(format!(
            "cargo bench -p {crate_name} --bench {bench_name} --no-run failed: {}",
            output.status
        ));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    for line in stdout.lines() {
        if !line.contains("\"reason\":\"compiler-artifact\"")
            || !line.contains("\"kind\":[\"bench\"]")
        {
            continue;
        }
        let Some(target_start) = line.find("\"target\":{") else {
            continue;
        };
        let Some(name) = json_str_field(&line[target_start..], "name") else {
            continue;
        };
        if name != bench_name {
            continue;
        }
        if let Some(exe) = json_str_field(line, "executable") {
            return Ok(PathBuf::from(exe));
        }
    }
    Err(format!(
        "no executable produced for {crate_name}::{bench_name} \
         (build failure, or no [[bench]] named `{bench_name}` in `{crate_name}`)"
    ))
}

/// Look up `t`'s prebuilt executable in `exe_map`, or a descriptive error
/// if `build_all_benches` didn't produce one for it (build failure, or a
/// bench living outside the default workspace members `--workspace`
/// covers).
fn resolve_exe<'a>(exe_map: &'a BTreeMap<String, PathBuf>, t: &Target) -> Result<&'a Path, String> {
    exe_map
        .get(&t.bench_name)
        .map(PathBuf::as_path)
        .ok_or_else(|| {
            format!(
                "no prebuilt executable for {}::{} — build_all_benches didn't produce one \
                 (build failure, or this bench isn't covered by `cargo bench --workspace --benches`)",
                t.crate_name, t.bench_name
            )
        })
}

/// Run a prebuilt bench executable directly — no `cargo` in the loop.
/// Stdout streams live to the terminal (matches [`cargo_bench`]).
fn run_bench_exe(repo_root: &Path, exe: &Path, extra: &[&str]) -> Result<(), String> {
    let mut cmd = Command::new(exe);
    cmd.current_dir(repo_root);
    if !extra.is_empty() {
        cmd.args(extra);
    }
    let status = cmd
        .status()
        .map_err(|e| format!("spawning {}: {e}", exe.display()))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{} exited with {status}", exe.display()))
    }
}

/// Like [`run_bench_exe`], but also returns the captured stdout for parsing
/// (`parse_bench_output`). Streams stdout LINE BY LINE as the child
/// produces it — logging (and thus echoing to `bench-run.log`) each line
/// the moment it arrives — rather than buffering the whole process's
/// output and only surfacing it after the process exits. A bench target
/// with many workloads that each take real time (a non-trivial per-
/// iteration setup, say) used to look completely frozen for the whole
/// target's duration: nothing printed until the LAST workload finished
/// and the captured buffer was dumped in bulk. Now every per-workload
/// `ns/op` line appears in real time, same as [`run_bench_exe`]'s
/// inherited-stdio calibration output already did.
fn run_bench_exe_captured(
    repo_root: &Path,
    exe: &Path,
    extra: &[&str],
    log: &mut RunLog,
) -> Result<String, String> {
    use std::io::{BufRead, BufReader};

    let mut cmd = Command::new(exe);
    cmd.current_dir(repo_root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit());
    if !extra.is_empty() {
        cmd.args(extra);
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("spawning {}: {e}", exe.display()))?;
    let stdout = child.stdout.take().expect("stdout was piped above");
    let mut captured = String::new();
    for line in BufReader::new(stdout).lines() {
        let line = line.map_err(|e| format!("reading stdout of {}: {e}", exe.display()))?;
        log.log(&line);
        captured.push_str(&line);
        captured.push('\n');
    }
    let status = child
        .wait()
        .map_err(|e| format!("waiting for {}: {e}", exe.display()))?;
    if status.success() {
        Ok(captured)
    } else {
        Err(format!("{} exited with {status}", exe.display()))
    }
}

/// Parse a bench binary's fixed-iteration-run stdout into
/// `("<bin>::<id>", ns_per_op)` pairs. Only matches data lines of the exact
/// shape the harness prints (`{id} {n} iters {ms} ms {ns_per} ns/op`);
/// header/footer/separator lines are silently skipped.
fn parse_bench_output(bin: &str, stdout: &str) -> Vec<(String, f64)> {
    let mut out = Vec::new();
    for line in stdout.lines() {
        let tokens: Vec<&str> = line.split_whitespace().collect();
        if tokens.len() == 7 && tokens[2] == "iters" && tokens[4] == "ms" && tokens[6] == "ns/op" {
            if let Ok(ns_per) = tokens[5].parse::<f64>() {
                out.push((format!("{bin}::{}", tokens[0]), ns_per));
            }
        }
    }
    out
}

/// `git rev-parse --short HEAD` in `repo_root`, or `"unknown"` if git isn't
/// available / the directory isn't a git repo — history recording must
/// never fail a sweep just because git is unavailable.
fn git_commit(repo_root: &Path) -> String {
    Command::new("git")
        .current_dir(repo_root)
        .args(["rev-parse", "--short", "HEAD"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".to_string())
}

/// Current Unix timestamp, 0 if the clock is somehow before the epoch —
/// used only for progress-log timestamps, never for correctness.
fn unix_now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

const HISTORY_FILE: &str = "bench-history.log";

/// Append one sweep record to `bench-history.log`. Plain text, not JSON —
/// trivially hand-parseable (`load_history`) without a serde dependency:
/// a `### ts=.. commit=.. scale=.. wall=..` header line, one `key=ns_per`
/// line per workload, then a blank line separating records.
fn append_history(repo_root: &Path, rec: &SweepRecord) -> Result<(), String> {
    let path = repo_root.join(HISTORY_FILE);
    let mut out = String::new();
    out.push_str(&format!(
        "### ts={} commit={} scale={:.6} wall={:.3}\n",
        rec.ts_epoch_secs, rec.commit, rec.scale, rec.wall_secs
    ));
    for (k, v) in &rec.workloads {
        out.push_str(&format!("{k}={v}\n"));
    }
    out.push('\n');
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(|e| format!("opening {}: {e}", path.display()))?;
    f.write_all(out.as_bytes())
        .map_err(|e| format!("writing {}: {e}", path.display()))
}

/// Parse `bench-history.log` into a chronologically-ordered list of sweeps.
fn load_history(repo_root: &Path) -> Result<Vec<SweepRecord>, String> {
    let path = repo_root.join(HISTORY_FILE);
    let Ok(text) = std::fs::read_to_string(&path) else {
        return Ok(Vec::new());
    };
    let mut records = Vec::new();
    let mut current: Option<SweepRecord> = None;
    for line in text.lines() {
        if let Some(header) = line.strip_prefix("### ") {
            if let Some(rec) = current.take() {
                records.push(rec);
            }
            let mut ts = 0u64;
            let mut commit = "unknown".to_string();
            let mut scale = 1.0f64;
            let mut wall = 0.0f64;
            for field in header.split_whitespace() {
                if let Some((k, v)) = field.split_once('=') {
                    match k {
                        "ts" => ts = v.parse().unwrap_or(0),
                        "commit" => commit = v.to_string(),
                        "scale" => scale = v.parse().unwrap_or(1.0),
                        "wall" => wall = v.parse().unwrap_or(0.0),
                        _ => {}
                    }
                }
            }
            current = Some(SweepRecord {
                ts_epoch_secs: ts,
                commit,
                scale,
                wall_secs: wall,
                workloads: Vec::new(),
            });
        } else if let Some(rec) = current.as_mut() {
            if let Some((k, v)) = line.split_once('=') {
                if let Ok(ns_per) = v.parse::<f64>() {
                    rec.workloads.push((k.to_string(), ns_per));
                }
            }
        }
    }
    if let Some(rec) = current.take() {
        records.push(rec);
    }
    Ok(records)
}

/// Minimal UTC "YYYY-MM-DD HH:MM:SS" formatter for a Unix timestamp — no
/// chrono dependency. Civil-from-days conversion is Howard Hinnant's
/// well-known public-domain algorithm (`chrono` and others use the same
/// method internally).
fn format_epoch_utc(epoch_secs: u64) -> String {
    let days = (epoch_secs / 86400) as i64;
    let secs_of_day = epoch_secs % 86400;
    let (h, m, s) = (
        secs_of_day / 3600,
        (secs_of_day % 3600) / 60,
        secs_of_day % 60,
    );

    let z = days + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365; // [0, 399]
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = doy - (153 * mp + 2) / 5 + 1; // [1, 31]
    let m_num = if mp < 10 { mp + 3 } else { mp - 9 }; // [1, 12]
    let year = if m_num <= 2 { y + 1 } else { y };

    format!("{year:04}-{m_num:02}-{d:02} {h:02}:{m:02}:{s:02}")
}

// ---------------------------------------------------------------------------
// Focused `run` — the "optimize one workload" loop: pick one bench (and
// optionally a workload mask), run it N times, aggregate, and diff against a
// rolling per-bench baseline.
// ---------------------------------------------------------------------------

/// Per-bench focused-run baselines. Sectioned plain text at the workspace
/// root — a `[<bench>]` header, then `key = ns_per` lines. Rolling: each
/// `run` overwrites its bench's section (unless `--keep-baseline`), so a
/// plain `run` always shows "delta since my last run of this bench". Safe
/// to delete or gitignore.
const BASELINE_FILE: &str = "bench-run-baselines.txt";

/// Parsed `run` invocation. `mask` selects workloads inside the bench (a
/// bare substring — a single workload name is just the narrowest mask);
/// `repeat` is how many times to run the selected set for a stable reading.
struct RunArgs {
    crate_name: String,
    bench_name: String,
    mask: Option<String>,
    scale: String,
    repeat: usize,
    keep_baseline: bool,
}

/// Parse `run`'s argv (already stripped of the `run` subcommand):
/// `<crate> <bench> [mask] [--scale s] [-n N | --repeat N] [--only mask]
/// [--keep-baseline]`. The mask may be given positionally (3rd arg) or via
/// `--only`; `--only` wins if both are present.
fn parse_run_args(args: &[String]) -> Result<RunArgs, String> {
    let usage = "usage: run <crate> <bench> [mask] [--scale s] [-n N | --repeat N] \
                 [--only <mask>] [--keep-baseline]";
    let (keep_baseline, args) = extract_flag(args, "--keep-baseline");
    let (scale_opt, args) = extract_value(&args, "--scale");
    let (only_opt, args) = extract_value(&args, "--only");
    let (repeat_long, args) = extract_value(&args, "--repeat");
    let (repeat_short, args) = extract_value(&args, "-n");

    let [crate_name, bench_name, positional @ ..] = args.as_slice() else {
        return Err(usage.to_string());
    };

    let repeat = repeat_long
        .or(repeat_short)
        .map(|s| {
            s.parse::<usize>()
                .map_err(|_| format!("--repeat/-n needs a positive integer, got `{s}`"))
        })
        .transpose()?
        .unwrap_or(1)
        .max(1);

    let mask = only_opt.or_else(|| positional.first().cloned());

    Ok(RunArgs {
        crate_name: crate_name.clone(),
        bench_name: bench_name.clone(),
        mask,
        scale: scale_opt.unwrap_or_else(|| "1".to_string()),
        repeat,
        keep_baseline,
    })
}

/// `(best/min, median, mean)` of a non-empty sample set. `median` averages
/// the two middle points on an even count. Empty input → all zeros (callers
/// never pass empty — a workload always produces at least one sample).
fn aggregate(samples: &[f64]) -> (f64, f64, f64) {
    if samples.is_empty() {
        return (0.0, 0.0, 0.0);
    }
    let mut sorted = samples.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let best = sorted[0];
    let mid = sorted.len() / 2;
    let median = if sorted.len() % 2 == 0 {
        (sorted[mid - 1] + sorted[mid]) / 2.0
    } else {
        sorted[mid]
    };
    let mean = samples.iter().sum::<f64>() / samples.len() as f64;
    (best, median, mean)
}

/// Load `bench-run-baselines.txt` into `bench -> (key -> ns_per)`.
fn load_baselines(repo_root: &Path) -> BTreeMap<String, BTreeMap<String, f64>> {
    let path = repo_root.join(BASELINE_FILE);
    let mut out: BTreeMap<String, BTreeMap<String, f64>> = BTreeMap::new();
    let Ok(text) = std::fs::read_to_string(&path) else {
        return out;
    };
    let mut current: Option<String> = None;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(bench) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            current = Some(bench.to_string());
            out.entry(bench.to_string()).or_default();
            continue;
        }
        if let (Some(bench), Some((k, v))) = (current.as_ref(), line.split_once('=')) {
            if let Ok(ns) = v.trim().parse::<f64>() {
                out.entry(bench.clone())
                    .or_default()
                    .insert(k.trim().to_string(), ns);
            }
        }
    }
    out
}

/// Rewrite `bench-run-baselines.txt` from `bench -> (key -> ns_per)`.
fn save_baselines(
    repo_root: &Path,
    map: &BTreeMap<String, BTreeMap<String, f64>>,
) -> Result<(), String> {
    let path = repo_root.join(BASELINE_FILE);
    let mut out = String::new();
    out.push_str("# Focused-run baselines (bench-scale-tool).\n");
    out.push_str(
        "# Per bench: [<bench>] header, then <bin>::<id> = <ns/op> (median of the run).\n",
    );
    out.push_str("# Rolling — each `bench-cli run` overwrites its bench unless --keep-baseline.\n");
    out.push_str("# Safe to delete or gitignore; it's a convenience baseline, not history.\n\n");
    for (bench, workloads) in map {
        if workloads.is_empty() {
            continue;
        }
        out.push_str(&format!("[{bench}]\n"));
        for (k, v) in workloads {
            out.push_str(&format!("{k} = {v}\n"));
        }
        out.push('\n');
    }
    std::fs::write(&path, out).map_err(|e| format!("writing {}: {e}", path.display()))
}

/// Print the per-workload aggregate table for a focused run: best/median/mean
/// across the `repeat` runs, plus the delta of THIS run's median vs the
/// stored baseline median (if any). Rows sorted by biggest regression first.
fn render_run_report(
    bench_name: &str,
    repeat: usize,
    samples: &BTreeMap<String, Vec<f64>>,
    baseline: &BTreeMap<String, f64>,
) {
    println!();
    println!(
        "  {:<46} {:>4} {:>11} {:>11} {:>11} {:>11}",
        format!("workload  (bench `{bench_name}`)"),
        "runs",
        "best",
        "median",
        "mean",
        "Δ median"
    );

    // Compute rows, sort by delta% desc (biggest regression first); workloads
    // with no baseline are shown last as "(new)".
    let mut rows: Vec<(String, usize, f64, f64, f64, Option<f64>)> = Vec::new();
    for (key, vals) in samples {
        let (best, median, mean) = aggregate(vals);
        let pct = baseline
            .get(key)
            .filter(|&&b| b != 0.0)
            .map(|&b| (median - b) / b * 100.0);
        rows.push((key.clone(), vals.len(), best, median, mean, pct));
    }
    rows.sort_by(|a, b| {
        let ka = a.5.unwrap_or(f64::NEG_INFINITY);
        let kb = b.5.unwrap_or(f64::NEG_INFINITY);
        kb.partial_cmp(&ka).unwrap_or(std::cmp::Ordering::Equal)
    });

    for (key, n, best, median, mean, pct) in &rows {
        let delta = match pct {
            Some(p) if *p > 1.0 => format!("{p:>+8.1}% slow"),
            Some(p) if *p < -1.0 => format!("{p:>+8.1}% fast"),
            Some(p) => format!("{p:>+8.1}%  ~"),
            None => "     (new)".to_string(),
        };
        println!("  {key:<46} {n:>4} {best:>11.2} {median:>11.2} {mean:>11.2} {delta:>11}");
    }
    let _ = repeat; // reflected per-row as `runs`; kept in the signature for clarity.
}

fn cmd_list(repo_root: &Path) -> Result<(), String> {
    let targets = discover_targets(repo_root)?;
    for t in &targets {
        println!("  {:<24} {}", t.crate_name, t.bench_name);
    }
    println!();
    println!("{} bench targets total.", targets.len());
    Ok(())
}

fn cmd_calibrate(repo_root: &Path, args: &[String]) -> Result<(), String> {
    let [crate_name, bench_name, rest @ ..] = args else {
        return Err("usage: calibrate <crate> <bench> [secs]".to_string());
    };
    let secs = rest.first().cloned().unwrap_or_else(|| "1".to_string());
    println!("==> calibrating {crate_name}::{bench_name} @ {secs}s");
    cargo_bench(repo_root, crate_name, bench_name, &["--calibrate", &secs])
}

/// Calibrate every target at `secs` seconds/workload. Shared by
/// `calibrate-all` and `calibrate-to-budget`. Runs each target's already-
/// built executable directly (via `exe_map`, from [`build_all_benches`]) —
/// no `cargo` invocation in this loop.
///
/// Two resilience properties that make a killed/interrupted run cheap to
/// resume, learned the hard way from a day of "47-target run dies on
/// target N, restart from target 1, hits a NEW bug on target M" cycles:
///
/// - **Continue past a failing target.** A single bad bench (a real bug in
///   ITS code, unrelated to calibration) used to abort the whole pass via
///   `?` — every other already-fine target had to be re-run from scratch
///   just to discover the NEXT unrelated bug one target later. Every
///   failure is now logged and collected; the pass keeps going, and the
///   caller gets one `Err` summarizing every target that failed, at the
///   very end.
/// - **Skip already-calibrated targets unless `force`.** `bench-iters.txt`
///   IS the checkpoint: if a target has at least one `{bench_name}::...`
///   entry already in the manifest, it was calibrated by a prior run (or
///   an earlier phase of this run) and is skipped. A `calibrate-all`/
///   `calibrate-to-budget` killed at target 38/47 resumes at 38, not 1,
///   on the next invocation — for free, no separate checkpoint format.
///   `force` (the CLI's `--force` flag) disables this and recalibrates
///   everything, e.g. after a code change that should invalidate old
///   counts.
///
/// Returns, on success, the number of targets ACTUALLY calibrated (i.e.
/// not skipped as already-calibrated) — callers that only need a wall-time
/// measurement (`calibrate-to-budget`'s probe phase) can skip the whole
/// probe/scale/confirm dance and go straight to a single sweep when this
/// is `0` (every target was already calibrated, nothing changed).
fn calibrate_all_at(
    repo_root: &Path,
    targets: &[Target],
    secs: &str,
    log: &mut RunLog,
    exe_map: &BTreeMap<String, PathBuf>,
    force: bool,
) -> Result<usize, String> {
    let manifest_path = repo_root.join("bench-iters.txt");
    let manifest = bench_scale_tool::load_manifest(&manifest_path);
    let mut failed: Vec<String> = Vec::new();
    let mut calibrated = 0usize;

    for (i, t) in targets.iter().enumerate() {
        let label = format!("{}::{}", t.crate_name, t.bench_name);
        if !force {
            let prefix = format!("{}::", t.bench_name);
            if manifest.keys().any(|k| k.starts_with(&prefix)) {
                log.log(&format!(
                    "--- [{}/{}] skipping {label} — already calibrated \
                     (bench-iters.txt has entries; pass --force to recalibrate) ---",
                    i + 1,
                    targets.len(),
                ));
                continue;
            }
        }
        log.log(&format!(
            "--- [{}/{}] calibrating {label} @ {secs}s ({}) ---",
            i + 1,
            targets.len(),
            format_epoch_utc(unix_now_secs())
        ));
        let exe = match resolve_exe(exe_map, t) {
            Ok(exe) => exe,
            Err(e) => {
                log.log(&format!("!!! {e} (continuing)"));
                failed.push(label);
                continue;
            }
        };
        let start = std::time::Instant::now();
        if let Err(e) = run_bench_exe(repo_root, exe, &["--calibrate", secs]) {
            log.log(&format!("!!! {e} (continuing)"));
            failed.push(label);
            continue;
        }
        calibrated += 1;
        log.log(&format!("    took {:.1}s", start.elapsed().as_secs_f64()));
    }

    if failed.is_empty() {
        Ok(calibrated)
    } else {
        Err(format!(
            "{} target(s) failed calibration: {}",
            failed.len(),
            failed.join(", ")
        ))
    }
}

/// One full sweep pass at `scale` over every target: runs each, parses its
/// captured stdout, returns `(wall_elapsed, workloads, fail_count)`. Shared
/// by `sweep` and `calibrate-to-budget` (the latter's probe/confirm passes
/// don't print the same summary/history footer `cmd_sweep` does). Runs
/// each target's already-built executable directly (via `exe_map`) — no
/// `cargo` invocation in this loop.
fn run_sweep_pass(
    repo_root: &Path,
    targets: &[Target],
    scale_str: &str,
    log: &mut RunLog,
    exe_map: &BTreeMap<String, PathBuf>,
) -> (std::time::Duration, Vec<(String, f64)>, usize) {
    let start = std::time::Instant::now();
    let mut fails = 0usize;
    let mut all_workloads: Vec<(String, f64)> = Vec::new();
    for (i, t) in targets.iter().enumerate() {
        log.log(&format!(
            "--- [{}/{}] running {}::{} @ scale={scale_str} ({}) ---",
            i + 1,
            targets.len(),
            t.crate_name,
            t.bench_name,
            format_epoch_utc(unix_now_secs())
        ));
        let target_start = std::time::Instant::now();
        let exe = match resolve_exe(exe_map, t) {
            Ok(exe) => exe,
            Err(e) => {
                log.log(&format!("!!! {e} (continuing)"));
                fails += 1;
                continue;
            }
        };
        match run_bench_exe_captured(repo_root, exe, &["--scale", scale_str], log) {
            Ok(stdout) => {
                all_workloads.extend(parse_bench_output(&t.bench_name, &stdout));
            }
            Err(e) => {
                log.log(&format!("!!! {e} (continuing)"));
                fails += 1;
            }
        }
        log.log(&format!(
            "    took {:.1}s",
            target_start.elapsed().as_secs_f64()
        ));
    }
    (start.elapsed(), all_workloads, fails)
}

fn record_sweep_history(
    repo_root: &Path,
    scale: f64,
    wall_secs: f64,
    workloads: Vec<(String, f64)>,
    log: &mut RunLog,
) {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let rec = SweepRecord {
        ts_epoch_secs: ts,
        commit: git_commit(repo_root),
        scale,
        wall_secs,
        workloads,
    };
    if let Err(e) = append_history(repo_root, &rec) {
        log.log(&format!("!! failed to record history: {e}"));
    } else {
        log.log(&format!(
            "==> recorded to {} ({} workloads)",
            HISTORY_FILE,
            rec.workloads.len()
        ));
    }
}

/// Pull a boolean `--flag` out of `args`, returning `(present, remaining)`
/// with the flag removed — the remaining positional args keep their
/// relative order.
fn extract_flag(args: &[String], flag: &str) -> (bool, Vec<String>) {
    let present = args.iter().any(|a| a == flag);
    let remaining = args.iter().filter(|a| *a != flag).cloned().collect();
    (present, remaining)
}

/// Pull a `--flag <value>` pair out of `args`, returning `(value, remaining)`
/// with both tokens removed — the remaining positional args keep their
/// relative order. `None` if the flag is absent (or present with no
/// following value).
fn extract_value(args: &[String], flag: &str) -> (Option<String>, Vec<String>) {
    let mut remaining = Vec::new();
    let mut value = None;
    let mut i = 0;
    while i < args.len() {
        if args[i] == flag {
            if let Some(v) = args.get(i + 1) {
                value = Some(v.clone());
                i += 2;
                continue;
            }
            // trailing flag with no value — just drop it.
            i += 1;
            continue;
        }
        remaining.push(args[i].clone());
        i += 1;
    }
    (value, remaining)
}

fn cmd_calibrate_all(repo_root: &Path, args: &[String]) -> Result<(), String> {
    let (force, args) = extract_flag(args, "--force");
    let secs = args.first().cloned().unwrap_or_else(|| "1".to_string());
    let targets = discover_targets(repo_root)?;
    let mut log = RunLog::open(repo_root);
    log.log("== building all bench targets (one cargo invocation) ==");
    let build_start = std::time::Instant::now();
    let exe_map = build_all_benches(repo_root)?;
    log.log(&format!(
        "    took {:.1}s",
        build_start.elapsed().as_secs_f64()
    ));
    match calibrate_all_at(repo_root, &targets, &secs, &mut log, &exe_map, force) {
        Ok(n) => {
            log.log(&format!(
                "==> calibrated {n} targets into bench-iters.txt ({} skipped)",
                targets.len() - n
            ));
            Ok(())
        }
        Err(e) => Err(e),
    }
}

/// Focused optimize-loop run. Builds ONE bench, runs the mask-selected
/// workloads `repeat` times, aggregates best/median/mean, and diffs this
/// run's median against the rolling per-bench baseline — the tight
/// edit → run → read-the-delta cycle for optimizing a single workload.
fn cmd_run(repo_root: &Path, args: &[String]) -> Result<(), String> {
    let ra = parse_run_args(args)?;

    match &ra.mask {
        Some(m) => println!(
            "==> run {}::{} mask=`{m}` x{} @ scale={}",
            ra.crate_name, ra.bench_name, ra.repeat, ra.scale
        ),
        None => println!(
            "==> run {}::{} (all workloads) x{} @ scale={}",
            ra.crate_name, ra.bench_name, ra.repeat, ra.scale
        ),
    }

    let exe = build_one_bench(repo_root, &ra.crate_name, &ra.bench_name)?;

    // Focused run: stream to stdout only (a no-op RunLog), never clobber the
    // sweep's `bench-run.log`.
    let mut log = RunLog { file: None };
    let mut extra: Vec<&str> = vec!["--scale", &ra.scale];
    if let Some(m) = &ra.mask {
        extra.push(m); // bare positional → the harness's workload filter.
    }

    // Collect ns/op samples per workload across the `repeat` runs.
    let mut samples: BTreeMap<String, Vec<f64>> = BTreeMap::new();
    for i in 0..ra.repeat {
        if ra.repeat > 1 {
            println!("--- run {}/{} ---", i + 1, ra.repeat);
        }
        let stdout = run_bench_exe_captured(repo_root, &exe, &extra, &mut log)?;
        let parsed = parse_bench_output(&ra.bench_name, &stdout);
        if parsed.is_empty() {
            return Err(format!(
                "no workloads ran for {}::{}{} — check the mask matches an actual workload id",
                ra.crate_name,
                ra.bench_name,
                ra.mask
                    .as_deref()
                    .map(|m| format!(" (mask `{m}`)"))
                    .unwrap_or_default()
            ));
        }
        for (key, ns) in parsed {
            samples.entry(key).or_default().push(ns);
        }
    }

    // Diff vs the rolling per-bench baseline, then refresh it (median).
    let mut baselines = load_baselines(repo_root);
    let prev = baselines.get(&ra.bench_name).cloned().unwrap_or_default();
    if prev.is_empty() {
        println!(
            "  (no baseline yet for `{}` — this run becomes it)",
            ra.bench_name
        );
    }
    render_run_report(&ra.bench_name, ra.repeat, &samples, &prev);

    if ra.keep_baseline {
        println!("  (--keep-baseline: baseline left unchanged)");
    } else {
        let medians: BTreeMap<String, f64> = samples
            .iter()
            .map(|(k, v)| (k.clone(), aggregate(v).1))
            .collect();
        baselines.insert(ra.bench_name.clone(), medians);
        save_baselines(repo_root, &baselines)?;
    }
    Ok(())
}

fn cmd_sweep(repo_root: &Path, args: &[String]) -> Result<(), String> {
    let scale_str = args.first().cloned().unwrap_or_else(|| "1".to_string());
    let scale: f64 = scale_str.parse().unwrap_or(1.0);
    let targets = discover_targets(repo_root)?;
    let mut log = RunLog::open(repo_root);
    log.log("== building all bench targets (one cargo invocation) ==");
    let build_start = std::time::Instant::now();
    let exe_map = build_all_benches(repo_root)?;
    log.log(&format!(
        "    took {:.1}s",
        build_start.elapsed().as_secs_f64()
    ));
    let (elapsed, all_workloads, fails) =
        run_sweep_pass(repo_root, &targets, &scale_str, &mut log, &exe_map);
    log.log("");
    log.log(&format!(
        "==> swept {} targets @ scale={scale_str} in {:.1}s ({}m {}s), {fails} failed",
        targets.len(),
        elapsed.as_secs_f64(),
        elapsed.as_secs() / 60,
        elapsed.as_secs() % 60
    ));
    log.log("==> per-workload ns/op is printed above by each bench binary;");
    log.log("    bench-iters.txt (repo root) holds the calibrated iteration counts.");

    record_sweep_history(
        repo_root,
        scale,
        elapsed.as_secs_f64(),
        all_workloads,
        &mut log,
    );

    if fails > 0 {
        return Err(format!("{fails} target(s) failed"));
    }
    Ok(())
}

/// Probe -> scale -> confirm cycle.
///
/// 1. **Probe-calibrate** every workload at a short budget (0.05s) —
///    just long enough for the proportional-jump calibrator to get one
///    non-trivial measurement per workload. This is ~6× faster than the
///    old 0.3s probe budget.
/// 2. **Probe-sweep** at scale=1 to measure actual wall time with those
///    probe-calibrated iteration counts.
/// 3. **Arithmetic scale** — multiply every iteration count in the
///    manifest by `target_secs / probe_wall`. No re-calibration pass:
///    iteration count is linear in calibration duration by construction
///    (the `Simple`/`Batched` bulk-timed loop), so `N_target =
///    N_probe * factor` gives the same result as re-running
///    `calibrate_all_at(probe_secs * factor)` — without paying for
///    another full pass through all ~680 workloads.
/// 4. **Confirm-sweep** at scale=1, recorded to history. Its printed
///    wall time tells you how close the single correction landed.
fn cmd_calibrate_to_budget(repo_root: &Path, args: &[String]) -> Result<(), String> {
    let (force, args) = extract_flag(args, "--force");
    let target_secs: f64 = args.first().and_then(|s| s.parse().ok()).unwrap_or(60.0);
    let probe_secs = 0.05f64;
    let targets = discover_targets(repo_root)?;
    let mut log = RunLog::open(repo_root);
    log.log(&format!(
        "progress is mirrored to {} (tail it if stdout is buffered/piped)",
        repo_root.join(RUN_LOG_FILE).display()
    ));

    log.log("== building all bench targets (one cargo invocation) ==");
    let build_start = std::time::Instant::now();
    let exe_map = build_all_benches(repo_root)?;
    log.log(&format!(
        "    took {:.1}s",
        build_start.elapsed().as_secs_f64()
    ));

    log.log(&format!(
        "== calibrate-to-budget: probing {} targets @ {probe_secs}s/workload ==",
        targets.len()
    ));
    let mut calibrate_errors: Vec<String> = Vec::new();
    let manifest_path = repo_root.join("bench-iters.txt");

    let probe_calibrated = match calibrate_all_at(
        repo_root,
        &targets,
        &probe_secs.to_string(),
        &mut log,
        &exe_map,
        force,
    ) {
        Ok(n) => n,
        Err(e) => {
            log.log(&format!("!! probe calibration: {e}"));
            calibrate_errors.push(e);
            0
        }
    };

    // If every target was already calibrated (probe_calibrated == 0),
    // the manifest already has final iteration counts — no need for a
    // probe sweep + arithmetic scale, which would just burn a full
    // ~60s sweep measuring counts that haven't changed. Skip straight
    // to a single sweep (recorded to history).
    if probe_calibrated > 0 {
        log.log("");
        log.log("== probe sweep (measuring actual wall time) ==");
        let (probe_elapsed, _probe_workloads, probe_fails) =
            run_sweep_pass(repo_root, &targets, "1", &mut log, &exe_map);
        let probe_wall = probe_elapsed.as_secs_f64();
        if probe_fails > 0 {
            log.log(&format!(
                "!! {probe_fails} target(s) failed during the probe sweep (see above)"
            ));
        }
        if probe_wall > 0.0 {
            let factor = target_secs / probe_wall;
            log.log("");
            log.log(&format!(
                "==> probe wall = {probe_wall:.1}s, target = {target_secs:.1}s, factor = {factor:.4}"
            ));
            let mut manifest = bench_scale_tool::load_manifest(&manifest_path);
            for v in manifest.values_mut() {
                *v = ((*v as f64) * factor).round().max(1.0) as u64;
            }
            if !bench_scale_tool::save_manifest(&manifest_path, &manifest) {
                return Err(format!(
                    "failed to write scaled manifest to {}",
                    manifest_path.display()
                ));
            }
            log.log(&format!(
                "==> scaled {} manifest entries by {factor:.4}x",
                manifest.len()
            ));
        }
    } else {
        log.log("");
        log.log("== all targets already calibrated — skipping probe sweep + scale ==");
    }

    log.log("");
    log.log("== sweep (scale=1, recorded to history) ==");
    let (confirm_elapsed, confirm_workloads, confirm_fails) =
        run_sweep_pass(repo_root, &targets, "1", &mut log, &exe_map);
    let confirm_wall = confirm_elapsed.as_secs_f64();
    log.log("");
    log.log(&format!(
        "==> confirmed: {} targets, wall = {confirm_wall:.1}s (target was {target_secs:.1}s), \
         {confirm_fails} failed",
        targets.len()
    ));

    record_sweep_history(repo_root, 1.0, confirm_wall, confirm_workloads, &mut log);

    // Refine: the confirming sweep measured the real wall time with the
    // scaled iteration counts. If it drifted from the target (non-linear
    // workloads, setup overhead, OS jitter), apply a second arithmetic
    // correction so the NEXT `sweep` lands closer to the budget — without
    // paying for another full pass.
    if confirm_wall > 0.0 {
        let refine_factor = target_secs / confirm_wall;
        if (refine_factor - 1.0).abs() > 0.02 {
            let mut manifest = bench_scale_tool::load_manifest(&manifest_path);
            for v in manifest.values_mut() {
                *v = ((*v as f64) * refine_factor).round().max(1.0) as u64;
            }
            if !bench_scale_tool::save_manifest(&manifest_path, &manifest) {
                return Err(format!(
                    "failed to write refined manifest to {}",
                    manifest_path.display()
                ));
            }
            log.log(&format!(
                "==> refinement: confirm wall {confirm_wall:.1}s vs target {target_secs:.1}s \
                 -> scaled manifest by {refine_factor:.4}x (next sweep should be closer)"
            ));
        } else {
            log.log(&format!(
                "==> confirm wall {confirm_wall:.1}s is within 2% of target {target_secs:.1}s — no refinement needed"
            ));
        }
    }

    if confirm_fails > 0 {
        calibrate_errors.push(format!(
            "{confirm_fails} target(s) failed in the confirming sweep"
        ));
    }

    if calibrate_errors.is_empty() {
        Ok(())
    } else {
        Err(calibrate_errors.join("; "))
    }
}

fn cmd_history(repo_root: &Path, args: &[String]) -> Result<(), String> {
    let n: usize = args.first().and_then(|s| s.parse().ok()).unwrap_or(10);
    let history = load_history(repo_root)?;
    if history.is_empty() {
        println!("no sweeps recorded yet — run `sweep` at least once.");
        return Ok(());
    }
    let start = history.len().saturating_sub(n);
    println!(
        "  {:<3} {:<19} {:<10} {:>8} {:>10} {:>14}",
        "#", "timestamp (UTC)", "commit", "scale", "wall(s)", "SUM(ns/op)"
    );
    for (idx, rec) in history[start..].iter().enumerate() {
        let sum_ns: f64 = rec.workloads.iter().map(|(_, v)| v).sum();
        // `#1` = most recent, matching history-diff's indexing convention.
        let display_idx = history.len() - (start + idx);
        println!(
            "  {:<3} {:<19} {:<10} {:>8.3} {:>10.2} {:>14.1}",
            display_idx,
            format_epoch_utc(rec.ts_epoch_secs),
            rec.commit,
            rec.scale,
            rec.wall_secs,
            sum_ns
        );
    }
    Ok(())
}

fn cmd_history_diff(repo_root: &Path, args: &[String]) -> Result<(), String> {
    let history = load_history(repo_root)?;
    if history.len() < 2 {
        println!(
            "need at least 2 recorded sweeps to diff — have {}.",
            history.len()
        );
        return Ok(());
    }
    // `1` = most recent. Default: compare the two most recent sweeps
    // (from=2 i.e. the older of the pair, to=1 i.e. the newer).
    let idx_from_end = |n: usize| history.len().checked_sub(n);
    let n_to: usize = args.first().and_then(|s| s.parse().ok()).unwrap_or(1);
    let n_from: usize = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(2);
    let (Some(i_from), Some(i_to)) = (idx_from_end(n_from), idx_from_end(n_to)) else {
        return Err(format!(
            "index out of range — have {} recorded sweeps",
            history.len()
        ));
    };
    let from = &history[i_from];
    let to = &history[i_to];

    let mut from_map: BTreeMap<&str, f64> = BTreeMap::new();
    for (k, v) in &from.workloads {
        from_map.insert(k.as_str(), *v);
    }
    let mut to_map: BTreeMap<&str, f64> = BTreeMap::new();
    for (k, v) in &to.workloads {
        to_map.insert(k.as_str(), *v);
    }

    let mut all_keys: Vec<&str> = from_map.keys().chain(to_map.keys()).copied().collect();
    all_keys.sort_unstable();
    all_keys.dedup();

    println!(
        "  from: #{n_from} {} ({})   to: #{n_to} {} ({})",
        format_epoch_utc(from.ts_epoch_secs),
        from.commit,
        format_epoch_utc(to.ts_epoch_secs),
        to.commit
    );
    println!();

    // Rows with both values sorted by biggest regression (slower) first;
    // added/removed workloads listed after, since a % delta isn't
    // meaningful for them.
    let mut rows: Vec<(&str, f64, f64, f64)> = Vec::new();
    let mut added: Vec<&str> = Vec::new();
    let mut removed: Vec<&str> = Vec::new();
    for k in &all_keys {
        match (from_map.get(k), to_map.get(k)) {
            (Some(&f), Some(&t)) => {
                let pct = if f != 0.0 { (t - f) / f * 100.0 } else { 0.0 };
                rows.push((k, f, t, pct));
            }
            (None, Some(_)) => added.push(k),
            (Some(_), None) => removed.push(k),
            (None, None) => {}
        }
    }
    rows.sort_by(|a, b| b.3.partial_cmp(&a.3).unwrap_or(std::cmp::Ordering::Equal));

    println!(
        "  {:<50} {:>12} {:>12} {:>9}",
        "workload", "before(ns)", "after(ns)", "delta%"
    );
    for (k, f, t, pct) in &rows {
        let marker = if *pct > 1.0 {
            "slower"
        } else if *pct < -1.0 {
            "faster"
        } else {
            "~"
        };
        println!("  {k:<50} {f:>12.2} {t:>12.2} {pct:>+8.1}% {marker}");
    }
    for k in &added {
        println!("  {k:<50} {:>12}", "(new)");
    }
    for k in &removed {
        println!("  {k:<50} {:>12}", "(removed)");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_bench_output_extracts_data_lines_only() {
        let stdout = "\
== run `record_id` (fixed iterations, scale=1.000) ==
  record_id_single/new                               5911488 iters    2360.899 ms      399.37 ns/op
  record_id_single/push_into_fresh_vec               1198932 iters     723.422 ms      603.39 ns/op
  ------------------------------------------------------------------------------------------
  `record_id` wall 3.194s   SUM(ns/op) = 1002.8
";
        let parsed = parse_bench_output("record_id", stdout);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].0, "record_id::record_id_single/new");
        assert!((parsed[0].1 - 399.37).abs() < 1e-6);
        assert_eq!(
            parsed[1].0,
            "record_id::record_id_single/push_into_fresh_vec"
        );
        assert!((parsed[1].1 - 603.39).abs() < 1e-6);
    }

    #[test]
    fn parse_bench_output_ignores_non_matching_lines() {
        let stdout = "some random noise\n== header ==\n\n";
        assert!(parse_bench_output("bin", stdout).is_empty());
    }

    #[test]
    fn extract_flag_removes_flag_and_reports_presence() {
        let args: Vec<String> = ["60", "--force"].iter().map(|s| s.to_string()).collect();
        let (present, remaining) = extract_flag(&args, "--force");
        assert!(present);
        assert_eq!(remaining, vec!["60".to_string()]);
    }

    #[test]
    fn extract_flag_absent_leaves_args_untouched() {
        let args: Vec<String> = ["60"].iter().map(|s| s.to_string()).collect();
        let (present, remaining) = extract_flag(&args, "--force");
        assert!(!present);
        assert_eq!(remaining, vec!["60".to_string()]);
    }

    #[test]
    fn calibrate_all_at_skips_already_calibrated_target_unless_forced() {
        use std::io::Write as _;

        let dir = std::env::temp_dir().join(format!(
            "bench-cli-test-{}",
            std::process::id().wrapping_add(line!())
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let manifest_path = dir.join("bench-iters.txt");
        std::fs::File::create(&manifest_path)
            .unwrap()
            .write_all(b"already_done::workload_a = 100\n")
            .unwrap();

        let targets = vec![
            Target {
                crate_name: "some-crate".to_string(),
                bench_name: "already_done".to_string(),
            },
            Target {
                crate_name: "some-crate".to_string(),
                bench_name: "not_done_yet".to_string(),
            },
        ];
        // Empty exe_map: `not_done_yet` (not skipped) will fail to resolve
        // its executable — that failure must be collected, not abort the
        // pass, and `already_done` must never reach `resolve_exe` at all.
        let exe_map = BTreeMap::new();
        let mut log = RunLog { file: None };

        let result = calibrate_all_at(&dir, &targets, "0.05", &mut log, &exe_map, false);

        let err = result.expect_err("not_done_yet has no executable, so this must fail");
        assert!(
            err.contains("not_done_yet"),
            "error must name the failing target: {err}"
        );
        assert!(
            !err.contains("already_done"),
            "already-calibrated target must be skipped, not attempted: {err}"
        );

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn format_epoch_utc_known_timestamps() {
        // 0 = 1970-01-01 00:00:00 UTC.
        assert_eq!(format_epoch_utc(0), "1970-01-01 00:00:00");
        // 1_700_000_000 = 2023-11-14 22:13:20 UTC (well-known reference value).
        assert_eq!(format_epoch_utc(1_700_000_000), "2023-11-14 22:13:20");
    }

    #[test]
    fn history_round_trip_preserves_records() {
        let dir = std::env::temp_dir().join(format!(
            "bench-cli-test-{}-{}",
            std::process::id(),
            "history_round_trip"
        ));
        std::fs::create_dir_all(&dir).unwrap();

        let rec1 = SweepRecord {
            ts_epoch_secs: 1000,
            commit: "abc123".to_string(),
            scale: 1.0,
            wall_secs: 12.5,
            workloads: vec![("bin::a".to_string(), 10.0), ("bin::b".to_string(), 20.0)],
        };
        let rec2 = SweepRecord {
            ts_epoch_secs: 2000,
            commit: "def456".to_string(),
            scale: 0.5,
            wall_secs: 6.25,
            workloads: vec![("bin::a".to_string(), 8.0), ("bin::c".to_string(), 30.0)],
        };

        append_history(&dir, &rec1).unwrap();
        append_history(&dir, &rec2).unwrap();

        let loaded = load_history(&dir).unwrap();
        assert_eq!(loaded.len(), 2);
        assert_eq!(loaded[0].ts_epoch_secs, 1000);
        assert_eq!(loaded[0].commit, "abc123");
        assert_eq!(loaded[0].scale, 1.0);
        assert_eq!(loaded[0].workloads, rec1.workloads);
        assert_eq!(loaded[1].ts_epoch_secs, 2000);
        assert_eq!(loaded[1].commit, "def456");
        assert_eq!(loaded[1].workloads, rec2.workloads);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_history_missing_file_returns_empty() {
        let dir = std::env::temp_dir().join("bench-cli-test-nonexistent-history-dir");
        let loaded = load_history(&dir).unwrap();
        assert!(loaded.is_empty());
    }

    #[test]
    fn history_diff_index_arithmetic() {
        // Mirrors cmd_history_diff's `idx_from_end`: with 5 records, #1 is
        // the most recent (index 4), #5 is the oldest (index 0).
        let len = 5usize;
        let idx_from_end = |n: usize| len.checked_sub(n);
        assert_eq!(idx_from_end(1), Some(4));
        assert_eq!(idx_from_end(5), Some(0));
        assert_eq!(idx_from_end(6), None, "asking for more history than exists");
    }

    fn strs(tokens: &[&str]) -> Vec<String> {
        tokens.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn extract_value_pulls_flag_and_value() {
        let (v, rest) = extract_value(&strs(&["a", "--scale", "0.5", "b"]), "--scale");
        assert_eq!(v.as_deref(), Some("0.5"));
        assert_eq!(rest, strs(&["a", "b"]));
    }

    #[test]
    fn extract_value_absent_is_none() {
        let (v, rest) = extract_value(&strs(&["a", "b"]), "--scale");
        assert_eq!(v, None);
        assert_eq!(rest, strs(&["a", "b"]));
    }

    #[test]
    fn parse_run_args_positional_mask_and_defaults() {
        let ra = parse_run_args(&strs(&["mycrate", "mybench", "new"])).unwrap();
        assert_eq!(ra.crate_name, "mycrate");
        assert_eq!(ra.bench_name, "mybench");
        assert_eq!(ra.mask.as_deref(), Some("new"));
        assert_eq!(ra.scale, "1");
        assert_eq!(ra.repeat, 1);
        assert!(!ra.keep_baseline);
    }

    #[test]
    fn parse_run_args_flags_in_any_order() {
        // repeat via -n, scale via --scale, mask via --only, keep-baseline flag.
        let ra = parse_run_args(&strs(&[
            "c",
            "b",
            "-n",
            "20",
            "--scale",
            "0.1",
            "--only",
            "insert",
            "--keep-baseline",
        ]))
        .unwrap();
        assert_eq!(ra.mask.as_deref(), Some("insert"));
        assert_eq!(ra.scale, "0.1");
        assert_eq!(ra.repeat, 20);
        assert!(ra.keep_baseline);
    }

    #[test]
    fn parse_run_args_only_overrides_positional_mask() {
        let ra = parse_run_args(&strs(&["c", "b", "positional", "--only", "flagmask"])).unwrap();
        assert_eq!(ra.mask.as_deref(), Some("flagmask"));
    }

    #[test]
    fn parse_run_args_repeat_floor_is_one() {
        let ra = parse_run_args(&strs(&["c", "b", "--repeat", "0"])).unwrap();
        assert_eq!(ra.repeat, 1);
    }

    #[test]
    fn parse_run_args_missing_positionals_errors() {
        assert!(parse_run_args(&strs(&["onlycrate"])).is_err());
    }

    #[test]
    fn aggregate_odd_and_even() {
        let (best, median, mean) = aggregate(&[10.0, 30.0, 20.0]);
        assert_eq!(best, 10.0);
        assert_eq!(median, 20.0);
        assert!((mean - 20.0).abs() < 1e-9);

        let (best, median, mean) = aggregate(&[10.0, 20.0, 30.0, 40.0]);
        assert_eq!(best, 10.0);
        assert_eq!(median, 25.0); // (20+30)/2
        assert!((mean - 25.0).abs() < 1e-9);

        let (best, median, mean) = aggregate(&[7.0]);
        assert_eq!((best, median, mean), (7.0, 7.0, 7.0));
    }

    #[test]
    fn parse_package_name_prefers_explicit() {
        let toml = "[package]\nname = \"real-name\"\nversion = \"0.1.0\"\n";
        assert_eq!(parse_package_name(toml).as_deref(), Some("real-name"));
        // A `name` under a non-[package] table must not be picked up.
        let toml2 = "[lib]\nname = \"libname\"\n[package]\nname = \"pkg\"\n";
        assert_eq!(parse_package_name(toml2).as_deref(), Some("pkg"));
        assert_eq!(parse_package_name("[package]\nversion=\"1\"\n"), None);
    }

    #[test]
    fn baselines_round_trip() {
        let dir = std::env::temp_dir().join(format!(
            "bench-cli-baseline-{}-{}",
            std::process::id(),
            line!()
        ));
        std::fs::create_dir_all(&dir).unwrap();

        let mut map: BTreeMap<String, BTreeMap<String, f64>> = BTreeMap::new();
        let mut a = BTreeMap::new();
        a.insert("record_id::new".to_string(), 131.6);
        a.insert("record_id::push".to_string(), 88.2);
        map.insert("record_id".to_string(), a);
        let mut b = BTreeMap::new();
        b.insert("filter_eval::eq".to_string(), 12.3);
        map.insert("filter_eval".to_string(), b);

        save_baselines(&dir, &map).unwrap();
        let loaded = load_baselines(&dir);
        assert_eq!(loaded, map);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn discover_targets_flat_and_crates_layout() {
        use std::io::Write as _;
        let root = std::env::temp_dir().join(format!(
            "bench-cli-discover-{}-{}",
            std::process::id(),
            line!()
        ));
        // Flat member: <root>/flatmember/Cargo.toml
        let flat = root.join("flatmember");
        std::fs::create_dir_all(&flat).unwrap();
        std::fs::File::create(flat.join("Cargo.toml"))
            .unwrap()
            .write_all(b"[package]\nname = \"flatpkg\"\n[[bench]]\nname = \"flatbench\"\nharness = false\n")
            .unwrap();
        // crates/ member: <root>/crates/nested/Cargo.toml
        let nested = root.join("crates").join("nested");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::File::create(nested.join("Cargo.toml"))
            .unwrap()
            .write_all(b"[package]\nname = \"nestedpkg\"\n[[bench]]\nname = \"nestedbench\"\nharness = false\n")
            .unwrap();

        let targets = discover_targets(&root).unwrap();
        let names: Vec<(String, String)> = targets
            .iter()
            .map(|t| (t.crate_name.clone(), t.bench_name.clone()))
            .collect();
        assert!(
            names.contains(&("flatpkg".to_string(), "flatbench".to_string())),
            "flat-layout member must be discovered: {names:?}"
        );
        assert!(
            names.contains(&("nestedpkg".to_string(), "nestedbench".to_string())),
            "crates/ member must be discovered: {names:?}"
        );

        let _ = std::fs::remove_dir_all(&root);
    }
}
