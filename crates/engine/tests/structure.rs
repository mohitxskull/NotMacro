//! Structural guards: file size and module reachability.
//!
//! `clippy::too_many_lines` only bounds a single function, so it cannot stop a
//! module from growing into an unmaintainable pile of many small functions.
//! This integration test walks every Rust source tree of every workspace member
//! (`src`, `tests`, `examples`, `benches`) and fails if any `.rs` file exceeds
//! [`MAX_LINES`].
//!
//! It also checks that every file under a crate's `src/` is reachable from a
//! `mod` declaration: an orphaned file is ignored by rustc, so it silently
//! stops compiling and its tests disappear from the suite.
//!
//! There are no exemptions by default. If generated data ever needs one, add
//! the file to [`ALLOWLIST`] with a comment explaining why it cannot be split.
//!
//! # Test layout
//!
//! Unit tests live inline in the file that owns the code they test; tests that
//! drive a whole module tree through its public surface live in that module's
//! `tests.rs` or `tests/` directory. A test belongs to exactly one of the two.

use std::fs;
use std::path::{Path, PathBuf};

/// Hard limit for a single `.rs` file, in lines.
const MAX_LINES: usize = 400;

/// Files exempt from the limit. Empty on purpose: nothing should be exempt.
const ALLOWLIST: &[&str] = &[];

/// Rust source trees checked for every workspace member, relative to its root.
const SOURCE_DIRS: &[&str] = &["src", "tests", "examples", "benches"];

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

/// Every workspace member directory.
///
/// Members live directly under the root (`xtask`) or in `crates/*`; the `fuzz`
/// crate is deliberately excluded from the workspace and must stay unguarded.
fn member_dirs(root: &Path) -> Vec<PathBuf> {
    let mut members = Vec::new();
    for parent in [root.to_path_buf(), root.join("crates")] {
        let Ok(entries) = fs::read_dir(&parent) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let excluded = path
                .file_name()
                .is_some_and(|name| name == "target" || name == "fuzz");
            if path.is_dir() && !excluded && path.join("Cargo.toml").is_file() {
                members.push(path);
            }
        }
    }
    members.sort();
    members
}

/// Recursively collects every `.rs` file below `dir`, if it exists.
fn collect_rust_sources(dir: &Path, out: &mut Vec<PathBuf>) {
    if !dir.exists() {
        return;
    }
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
    let members = member_dirs(&root);
    assert!(!members.is_empty(), "found no workspace members");

    let mut files = Vec::new();
    for member in &members {
        for dir in SOURCE_DIRS {
            collect_rust_sources(&member.join(dir), &mut files);
        }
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

/// A crate root is compiled directly by Cargo; it is not declared by a module.
fn is_crate_root(path: &Path) -> bool {
    matches!(
        path.file_name().and_then(|name| name.to_str()),
        Some("lib.rs" | "main.rs")
    )
}

/// Files that may declare the module owning `dir`.
///
/// A directory-style module is declared by its `mod.rs`, a top-level module by
/// the crate root (`lib.rs`/`main.rs`), and the rest by the sibling `<dir>.rs`.
fn owning_modules(dir: &Path) -> Vec<PathBuf> {
    let mod_rs = dir.join("mod.rs");
    if mod_rs.is_file() {
        return vec![mod_rs];
    }
    if dir.file_name().is_some_and(|name| name == "src") {
        return ["lib.rs", "main.rs"]
            .into_iter()
            .map(|root| dir.join(root))
            .filter(|candidate| candidate.is_file())
            .collect();
    }
    match (dir.parent(), dir.file_name()) {
        (Some(parent), Some(name)) => {
            let sibling = parent.join(name).with_extension("rs");
            if sibling.is_file() {
                vec![sibling]
            } else {
                Vec::new()
            }
        }
        _ => Vec::new(),
    }
}

/// Whether `source` declares `mod <stem>;` (any visibility, not a comment).
fn declares_module(source: &str, stem: &str) -> bool {
    let needle = format!("mod {stem}");
    source.lines().any(|line| {
        let line = line.trim_start();
        if line.starts_with("//") {
            return false;
        }
        line.find(&needle)
            .is_some_and(|at| line[at + needle.len()..].trim_start().starts_with(';'))
    })
}

/// Checks that `file` is reachable from a `mod` declaration in its owner.
fn check_declared(file: &Path) -> Result<(), String> {
    let dir = file
        .parent()
        .ok_or_else(|| format!("{} has no parent", file.display()))?;
    let is_mod = file.file_name().is_some_and(|name| name == "mod.rs");
    let (stem, owner_dir) = if is_mod {
        let stem = dir
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| format!("{} has no directory name", dir.display()))?;
        let parent = dir
            .parent()
            .ok_or_else(|| format!("{} has no parent", dir.display()))?;
        (stem, parent)
    } else {
        let stem = file
            .file_stem()
            .and_then(|name| name.to_str())
            .ok_or_else(|| format!("{} has no file stem", file.display()))?;
        (stem, dir)
    };

    let owners = owning_modules(owner_dir);
    if owners.is_empty() {
        return Err(format!("{}: no owning module file found", file.display()));
    }
    for owner in &owners {
        let source = fs::read_to_string(owner)
            .map_err(|error| format!("cannot read {}: {error}", owner.display()))?;
        if declares_module(&source, stem) {
            return Ok(());
        }
    }
    Err(format!(
        "{} is not reachable from a `mod {stem};` declaration in {}",
        file.display(),
        owners
            .iter()
            .map(|owner| owner.display().to_string())
            .collect::<Vec<_>>()
            .join(" or ")
    ))
}

#[test]
fn every_source_module_is_declared() {
    let root = workspace_root();
    let mut files = Vec::new();
    for member in member_dirs(&root) {
        collect_rust_sources(&member.join("src"), &mut files);
    }
    files.sort();
    assert!(!files.is_empty(), "found no Rust sources under {root:?}");

    let mut checked = 0usize;
    let mut offenders: Vec<String> = files
        .iter()
        .filter(|file| !is_crate_root(file))
        .inspect(|_| checked += 1)
        .filter_map(|file| check_declared(file).err())
        .map(|message| format!("  {message}"))
        .collect();
    offenders.sort();

    assert!(checked > 0, "checked no modules under {root:?}");
    assert!(
        offenders.is_empty(),
        "{} source file(s) are unreachable from a `mod` declaration (rustc \
         silently ignores them, including their tests):\n{}",
        offenders.len(),
        offenders.join("\n")
    );
}
