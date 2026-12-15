//! Cross-platform golden checksums for the deterministic RTS simulation.
//!
//! The fixture in `tests/golden/checksums.txt` records `tick checksum` pairs
//! from one canonical headless run. The scenario submits a fixed command script
//! (select, move, attack-move, production, stop, build) at fixed ticks through
//! `Game::push_local_command`, the same buffer the app and network use, so
//! command ordering, the deferred-command inbox and their effect on the
//! checksum are part of the golden contract. The same test runs on Windows and
//! Linux in CI (`.github/workflows/determinism.yml`), so a platform-dependent
//! result fails the build instead of silently diverging.
//!
//! Regenerate the fixture on any platform with:
//!
//! ```text
//! NOTMACRO_UPDATE_GOLDEN=1 cargo test -p notmacro-game --test golden_checksums
//! ```
//!
//! (`$env:NOTMACRO_UPDATE_GOLDEN = "1"` in PowerShell.)
//!
//! The fixture is a contract. Adding or changing the scenario (as when the
//! command script was added) changes every checksum, so regenerate it only
//! after understanding the diff. A checksum change *without* a scenario change
//! is a determinism regression, not a fixture update.

use std::fs;
use std::path::{Path, PathBuf};

use notmacro_game::world::{Game, PlayerCommand, UnitKind, MAP_H, MAP_W};

/// Seed shared with the headless example's default run.
const SEED: u64 = 7;
/// Number of simulated ticks.
const TICKS: u64 = 600;
/// Record a checksum every this many ticks (plus the final tick).
const STRIDE: u64 = 30;

fn golden_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("golden")
        .join("checksums.txt")
}

fn parse(text: &str) -> Vec<(u64, u64)> {
    text.lines()
        .filter_map(|line| {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                return None;
            }
            let mut fields = line.split_whitespace();
            let tick: u64 = fields.next()?.parse().ok()?;
            let checksum: u64 = fields
                .next()?
                .strip_prefix("0x")
                .and_then(|hex| u64::from_str_radix(hex, 16).ok())?;
            Some((tick, checksum))
        })
        .collect()
}

fn render(samples: &[(u64, u64)]) -> String {
    let mut text = format!(
        "# NotMacro deterministic golden checksums\n\
         # seed: {SEED}\n\
         # ticks: {TICKS}\n\
         # commands: submitted at fixed ticks via push_local_command (see golden_checksums.rs)\n\
         # format: tick checksum_hex\n\
         # regenerate: NOTMACRO_UPDATE_GOLDEN=1 cargo test -p notmacro-game --test golden_checksums\n"
    );
    for (tick, checksum) in samples {
        text.push_str(&format!("{tick} 0x{checksum:016x}\n"));
    }
    text
}

/// Fixed command script: `(submission tick, command)`.
///
/// Commands go through [`Game::push_local_command`] exactly like the app does;
/// the tick is when they enter the buffer, so the buffer's fixed latency and
/// the order of same-tick commands are both exercised. Keep this list short so
/// the run stays fast.
fn script() -> Vec<(u64, PlayerCommand)> {
    vec![
        (
            30,
            PlayerCommand::Select {
                x0: 0,
                y0: 0,
                x1: MAP_W - 1,
                y1: MAP_H - 1,
            },
        ),
        (60, PlayerCommand::Move { x: 200, y: 200 }),
        (120, PlayerCommand::AttackMove { x: 40, y: 210 }),
        (
            180,
            PlayerCommand::Queue {
                kind: UnitKind::Infantry,
            },
        ),
        (240, PlayerCommand::Stop),
        (
            300,
            PlayerCommand::Build {
                x: 100,
                y: 100,
                kind: 0,
            },
        ),
    ]
}

fn run() -> Vec<(u64, u64)> {
    let mut game = Game::new(SEED);
    let script = script();
    assert!(
        script.iter().all(|(when, _)| *when < TICKS),
        "the command script must fit inside the sampled window"
    );

    let mut samples = vec![(0, game.checksum())];
    for tick in 1..=TICKS {
        for entry in &script {
            if entry.0 == tick {
                game.push_local_command(entry.1);
            }
        }
        game.tick();
        if tick % STRIDE == 0 || tick == TICKS {
            assert_eq!(game.sim().tick, tick, "simulation clock must follow ticks");
            samples.push((tick, game.checksum()));
        }
    }
    samples
}

#[test]
fn golden_checksums_match() {
    let actual = run();
    if std::env::var_os("NOTMACRO_UPDATE_GOLDEN").is_some() {
        let path = golden_path();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create golden directory");
        }
        fs::write(&path, render(&actual)).expect("write golden checksums");
        eprintln!("updated {}", path.display());
        return;
    }

    let text = fs::read_to_string(golden_path()).expect("read golden checksums");
    let expected = parse(&text);
    assert_eq!(
        expected.len(),
        actual.len(),
        "golden file has {} entries, run has {}",
        expected.len(),
        actual.len()
    );
    for (expected, actual) in expected.iter().zip(&actual) {
        assert_eq!(
            expected, actual,
            "checksum mismatch at tick {}: golden {:#018x}, actual {:#018x}; regenerate with \
             NOTMACRO_UPDATE_GOLDEN=1",
            actual.0, expected.1, actual.1
        );
    }
}
