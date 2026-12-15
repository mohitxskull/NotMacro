//! Workspace helper tasks, run through the `cargo xtask` alias.
//!
//! ```text
//! cargo xtask bench-save                 # record target/criterion as the baseline
//! cargo xtask bench-check                # fail on a >15% regression
//! cargo xtask bench-check --threshold 20
//! ```
//!
//! The baseline is a committed JSON map from criterion benchmark id to its
//! median estimate in nanoseconds. Ids are the benchmark's path under
//! `target/criterion` (for example `engine.sim/tick`).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const DEFAULT_BASELINE: &str = "xtask/bench-baseline.json";
const DEFAULT_THRESHOLD: f64 = 15.0;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(command) = args.first() else {
        print_help();
        return ExitCode::FAILURE;
    };
    let options = Options::parse(&args[1..]);
    match command.as_str() {
        "bench-save" => save(&options),
        "bench-check" => check(&options),
        other => {
            eprintln!("unknown command {other:?}");
            print_help();
            ExitCode::FAILURE
        }
    }
}

fn print_help() {
    eprintln!("usage: cargo xtask <bench-save|bench-check> [--baseline FILE] [--threshold PCT]");
}

/// Parsed command-line options shared by both commands.
struct Options {
    baseline: PathBuf,
    threshold: f64,
}

impl Options {
    fn parse(args: &[String]) -> Self {
        let mut options = Self {
            baseline: PathBuf::from(DEFAULT_BASELINE),
            threshold: std::env::var("BENCH_MAX_REGRESSION_PERCENT")
                .ok()
                .and_then(|value| value.parse().ok())
                .unwrap_or(DEFAULT_THRESHOLD),
        };
        let mut args = args.iter();
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--baseline" => {
                    let value = args.next().expect("--baseline expects a path");
                    options.baseline = PathBuf::from(value);
                }
                "--threshold" => {
                    let value = args.next().expect("--threshold expects a number");
                    options.threshold = value.parse().expect("--threshold must be a number");
                }
                other => panic!("unknown option {other:?}"),
            }
        }
        options
    }
}

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask lives in the workspace")
        .to_path_buf()
}

fn criterion_dir() -> PathBuf {
    let target = match std::env::var_os("CARGO_TARGET_DIR") {
        Some(dir) => {
            let dir = PathBuf::from(dir);
            if dir.is_absolute() {
                dir
            } else {
                workspace_root().join(dir)
            }
        }
        None => workspace_root().join("target"),
    };
    target.join("criterion")
}

/// Collects every `new/estimates.json` under `dir` as `benchmark id -> median ns`.
fn collect_estimates(dir: &Path) -> BTreeMap<String, f64> {
    let mut estimates = BTreeMap::new();
    walk(dir, dir, &mut estimates);
    estimates
}

fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, f64>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            walk(root, &path, out);
        } else if is_new_estimates(&path) {
            if let Some((id, median)) = benchmark_id(root, &path).zip(median_nanos(&path)) {
                out.insert(id, median);
            }
        }
    }
}

fn is_new_estimates(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|name| name == "estimates.json")
        && path
            .parent()
            .and_then(Path::file_name)
            .is_some_and(|name| name == "new")
}

/// `target/criterion/<group>/<bench>/new/estimates.json` -> `<group>/<bench>`.
fn benchmark_id(root: &Path, estimates: &Path) -> Option<String> {
    let relative = estimates.strip_prefix(root).ok()?;
    let parts: Vec<&str> = relative.iter().filter_map(|part| part.to_str()).collect();
    // Last two components are `new/estimates.json`.
    if parts.len() < 3 {
        return None;
    }
    Some(parts[..parts.len() - 2].join("/"))
}

fn median_nanos(estimates: &Path) -> Option<f64> {
    let bytes = fs::read(estimates).ok()?;
    let value: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    value.get("median")?.get("point_estimate")?.as_f64()
}

fn save(options: &Options) -> ExitCode {
    let dir = criterion_dir();
    let estimates = collect_estimates(&dir);
    if estimates.is_empty() {
        eprintln!(
            "no criterion results under {}; run `cargo bench` first",
            dir.display()
        );
        return ExitCode::FAILURE;
    }
    let baseline = serde_json::json!({
        "platform": format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH),
        "note": "Medians in ns from `cargo bench`. Refresh with `cargo xtask bench-save` on the CI runner: absolute timings differ across machines.",
        "benchmarks": estimates,
    });
    let text = serde_json::to_string_pretty(&baseline).expect("baseline serializes");
    fs::write(&options.baseline, text).expect("write baseline");
    println!(
        "saved {} benchmarks to {}",
        estimates.len(),
        options.baseline.display()
    );
    ExitCode::SUCCESS
}

fn check(options: &Options) -> ExitCode {
    let text = match fs::read_to_string(&options.baseline) {
        Ok(text) => text,
        Err(error) => {
            eprintln!("cannot read {}: {error}", options.baseline.display());
            return ExitCode::FAILURE;
        }
    };
    let baseline: serde_json::Value = serde_json::from_str(&text).expect("baseline is valid JSON");
    let saved = baseline
        .get("benchmarks")
        .and_then(serde_json::Value::as_object)
        .expect("baseline has a `benchmarks` object");
    let platform = baseline
        .get("platform")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("unknown");

    let current = collect_estimates(&criterion_dir());
    if current.is_empty() {
        eprintln!("no criterion results; run `cargo bench` first");
        return ExitCode::FAILURE;
    }

    let mut rows: Vec<(f64, &str, f64, f64)> = Vec::new();
    let mut regressions: Vec<(&str, f64)> = Vec::new();
    let mut missing = 0usize;
    for (id, baseline) in saved {
        let Some(baseline) = baseline.as_f64() else {
            continue;
        };
        match current.get(id) {
            Some(&now) => {
                let change = (now - baseline) / baseline * 100.0;
                rows.push((change, id.as_str(), baseline, now));
                if change > options.threshold {
                    regressions.push((id.as_str(), change));
                }
            }
            None => missing += 1,
        }
    }
    rows.sort_by(|a, b| b.0.total_cmp(&a.0));

    println!(
        "baseline {} (captured on {platform}), threshold +{:.1}%",
        options.baseline.display(),
        options.threshold
    );
    for (change, id, baseline, now) in rows.iter().take(20) {
        println!("  {change:>+8.1}%  {id:<34} {baseline:>12.0} -> {now:>12.0} ns");
    }
    if rows.len() > 20 {
        println!("  ... {} more", rows.len() - 20);
    }
    if missing > 0 {
        println!("  {missing} baseline benchmark(s) were not run this time");
    }

    if regressions.is_empty() {
        println!(
            "no benchmark regressed by more than {:.1}%",
            options.threshold
        );
        ExitCode::SUCCESS
    } else {
        eprintln!(
            "{} benchmark(s) regressed by more than {:.1}%:",
            regressions.len(),
            options.threshold
        );
        for (id, change) in &regressions {
            eprintln!("  {change:>+8.1}%  {id}");
        }
        ExitCode::FAILURE
    }
}
