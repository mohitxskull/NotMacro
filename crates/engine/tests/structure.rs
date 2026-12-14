//! Structural guard: keeps every source file small enough to stay focused.
//!
//! `clippy::too_many_lines` only bounds a single function, so it cannot stop a
//! module from growing into an unmaintainable pile of many small functions.
//! This integration test walks the engine and game sources and fails if any
//! `.rs` file exceeds [`MAX_LINES`].
//!
//! There are no exemptions by default. If generated data ever needs one, add
//! the file to [`ALLOWLIST`] with a comment explaining why it cannot be split.

use std::fs;
use std::path::{Path, PathBuf};

/// Hard limit for a single `.rs` file, in lines.
const MAX_LINES: usize = 400;

/// Files exempt from the limit. Empty on purpose: nothing should be exempt.
const ALLOWLIST: &[&str] = &[];

/// Source trees covered by the check, relative to the workspace root.
const SOURCE_DIRS: &[&str] = &["crates/engine/src", "crates/game/src"];

/// Locates the workspace root from this crate's manifest directory.
///
/// The engine crate lives at `<root>/crates/engine`, so two ancestors up from
/// `CARGO_MANIFEST_DIR` is the workspace root.
fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("engine crate lives two levels below the workspace root")
        .to_path_buf()
}

/// Recursively collects every `.rs` file below `dir`.
fn collect_rust_sources(dir: &Path, out: &mut Vec<PathBuf>) {
    let entries =
        fs::read_dir(dir).unwrap_or_else(|e| panic!("cannot read {}: {e}", dir.display()));
    for entry in entries {
        let path = entry.expect("readable directory entry").path();
        if path.is_dir() {
            collect_rust_sources(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
}

/// Counts lines the same way an editor does, independent of the trailing
/// newline at the end of the file.
fn line_count(path: &Path) -> usize {
    fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()))
        .lines()
        .count()
}

#[test]
fn source_files_stay_within_the_line_budget() {
    let root = workspace_root();
    let mut files = Vec::new();
    for dir in SOURCE_DIRS {
        collect_rust_sources(&root.join(dir), &mut files);
    }
    assert!(
        !files.is_empty(),
        "found no Rust sources under {}",
        root.display()
    );

    let mut offenders: Vec<(usize, PathBuf)> = files
        .into_iter()
        .filter(|path| !ALLOWLIST.iter().any(|allowed| path.ends_with(*allowed)))
        .map(|path| (line_count(&path), path))
        .filter(|(lines, _)| *lines > MAX_LINES)
        .collect();
    offenders.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));

    assert!(
        offenders.is_empty(),
        "{} source file(s) exceed the {MAX_LINES}-line budget:\n{}",
        offenders.len(),
        offenders
            .iter()
            .map(|(lines, path)| format!(
                "  {lines:>4}  {}",
                path.strip_prefix(&root).unwrap_or(path).display()
            ))
            .collect::<Vec<_>>()
            .join("\n")
    );
}
