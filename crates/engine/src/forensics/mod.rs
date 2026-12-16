//! Desync forensics: find the first divergent tick and minimise the input set
//! that reproduces it.
//!
//! Given two checksum logs (for example `Replay::checksums()` from two runs of
//! the same seed, or a log recorded on two machines), [`first_divergence`]
//! reports the earliest tick where they disagree, comparing by *tick* rather
//! than by position so a dropped entry is itself a divergence.
//!
//! [`minimise`] is delta debugging (ddmin) over an arbitrary command list: it
//! drops chunks of commands while a caller-supplied predicate still says the
//! bug reproduces, yielding a small witness subsequence in the original order.
//!
//! [`DesyncReport`] ties both together and renders a human-readable summary or
//! machine-readable JSON.
//!
//! # Example
//!
//! ```
//! use notmacro_engine::forensics::{first_divergence, minimise};
//!
//! let expected = [(0, 0x11), (1, 0x22), (2, 0x33)];
//! let actual = [(0, 0x11), (1, 0x99), (2, 0x33)];
//! let divergence = first_divergence(&expected, &actual).unwrap();
//! assert_eq!(divergence.tick, 1);
//!
//! // Commands are opaque; the predicate re-runs the simulation.
//! let commands = vec![1, 2, 3, 4, 5];
//! let result = minimise(&commands, |candidate| {
//!     candidate.contains(&2) && candidate.contains(&4)
//! });
//! assert_eq!(result.commands, vec![2, 4]);
//! ```

mod log;
mod report;

#[cfg(test)]
mod tests;

pub use log::{parse_checksum_log, ChecksumLogError};
pub use report::DesyncReport;

/// One `(tick, checksum)` entry of a checksum log.
pub type Checksum = (u64, u64);

/// Why two logs disagreed at a tick.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DivergenceKind {
    /// Both logs recorded the tick, with different checksums.
    ChecksumMismatch,
    /// The expected log has the tick; the actual log does not.
    MissingActual,
    /// The actual log has the tick; the expected log does not.
    MissingExpected,
}

impl DivergenceKind {
    /// Stable machine-readable name (used by the JSON report).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ChecksumMismatch => "checksum_mismatch",
            Self::MissingActual => "missing_actual",
            Self::MissingExpected => "missing_expected",
        }
    }
}

/// The first tick where two checksum logs disagree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Divergence {
    /// The tick of the first disagreement.
    pub tick: u64,
    /// What kind of disagreement it was.
    pub kind: DivergenceKind,
    /// The expected checksum at `tick`, if the expected log recorded it.
    pub expected: Option<u64>,
    /// The actual checksum at `tick`, if the actual log recorded it.
    pub actual: Option<u64>,
}

/// Finds the first divergence between two tick-sorted checksum logs.
///
/// Both slices must be sorted ascending by tick; [`parse_checksum_log`]
/// guarantees that for text logs. The logs are walked together by tick, so
/// entries may be missing on either
/// side (that is reported as [`DivergenceKind::MissingActual`] or
/// [`DivergenceKind::MissingExpected`]). If a log repeats a tick, the first
/// entry for that tick is the one compared. Returns `None` when every tick
/// present in both logs agrees and neither log has extra ticks.
pub fn first_divergence(expected: &[Checksum], actual: &[Checksum]) -> Option<Divergence> {
    let mut i = 0;
    let mut j = 0;
    while i < expected.len() && j < actual.len() {
        let (expected_tick, expected_hash) = expected[i];
        let (actual_tick, actual_hash) = actual[j];
        match expected_tick.cmp(&actual_tick) {
            std::cmp::Ordering::Less => {
                return Some(Divergence {
                    tick: expected_tick,
                    kind: DivergenceKind::MissingActual,
                    expected: Some(expected_hash),
                    actual: None,
                })
            }
            std::cmp::Ordering::Greater => {
                return Some(Divergence {
                    tick: actual_tick,
                    kind: DivergenceKind::MissingExpected,
                    expected: None,
                    actual: Some(actual_hash),
                })
            }
            std::cmp::Ordering::Equal => {
                if expected_hash != actual_hash {
                    return Some(Divergence {
                        tick: expected_tick,
                        kind: DivergenceKind::ChecksumMismatch,
                        expected: Some(expected_hash),
                        actual: Some(actual_hash),
                    });
                }
                // Only the first entry of a repeated tick is compared; later
                // duplicates on either side are skipped, not reported missing.
                let tick = expected_tick;
                while i < expected.len() && expected[i].0 == tick {
                    i += 1;
                }
                while j < actual.len() && actual[j].0 == tick {
                    j += 1;
                }
            }
        }
    }
    if let Some(&(tick, hash)) = expected.get(i) {
        return Some(Divergence {
            tick,
            kind: DivergenceKind::MissingActual,
            expected: Some(hash),
            actual: None,
        });
    }
    actual.get(j).map(|&(tick, hash)| Divergence {
        tick,
        kind: DivergenceKind::MissingExpected,
        expected: None,
        actual: Some(hash),
    })
}

/// Outcome of [`minimise`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Minimised<T> {
    /// The smallest command list found (a subsequence of the input).
    pub commands: Vec<T>,
    /// Whether `commands` still satisfies the reproduction predicate.
    pub reproduced: bool,
    /// How many candidate lists the predicate was called with.
    pub trials: usize,
}

/// Delta-debugs `commands` by dropping chunks while `reproduces` still holds.
///
/// The predicate is called with a candidate subsequence and must return `true`
/// when that candidate reproduces the bug (typically it re-runs the simulation
/// and compares the checksum at the divergent tick). Order is preserved and
/// commands need only be `Clone`.
///
/// - If the full list does not reproduce, it is returned unchanged with
///   `reproduced = false`.
/// - If the empty list reproduces, the result is empty.
/// - Otherwise the returned list is a subsequence that reproduces and from
///   which no whole chunk could be removed, so it is a small witness rather
///   than a proven 1-minimal one.
pub fn minimise<T: Clone, F: FnMut(&[T]) -> bool>(
    commands: &[T],
    mut reproduces: F,
) -> Minimised<T> {
    let mut trials = 0usize;
    let mut check = |candidate: &[T]| {
        trials += 1;
        reproduces(candidate)
    };

    if !check(commands) {
        return Minimised {
            commands: commands.to_vec(),
            reproduced: false,
            trials,
        };
    }
    if commands.is_empty() || check(&[]) {
        return Minimised {
            commands: Vec::new(),
            reproduced: true,
            trials,
        };
    }

    let mut current = commands.to_vec();
    let mut granularity = 2usize;
    while current.len() >= 2 {
        let chunk = current.len().div_ceil(granularity);
        let mut reduced = false;
        let mut start = 0;
        while start < current.len() {
            let end = (start + chunk).min(current.len());
            let mut candidate = Vec::with_capacity(current.len() - (end - start));
            candidate.extend_from_slice(&current[..start]);
            candidate.extend_from_slice(&current[end..]);
            if check(&candidate) {
                current = candidate;
                granularity = granularity.saturating_sub(1).max(2);
                reduced = true;
                break;
            }
            start = end;
        }
        if !reduced {
            if granularity >= current.len() {
                break;
            }
            granularity = (granularity * 2).min(current.len());
        }
    }

    Minimised {
        commands: current,
        reproduced: true,
        trials,
    }
}
