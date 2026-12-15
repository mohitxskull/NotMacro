//! Parser for the text checksum-log format used by the forensics CLI.
//!
//! One `tick checksum` pair per line; `checksum` is decimal or `0x` hex and
//! `#` starts a comment. Blank and comment-only lines are skipped.

use std::fmt;

use super::Checksum;

/// Why a checksum log could not be parsed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChecksumLogError {
    /// 1-based line number of the offending line.
    pub line: usize,
    /// What was wrong with it.
    pub message: String,
}

impl fmt::Display for ChecksumLogError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "line {}: {}", self.line, self.message)
    }
}

impl std::error::Error for ChecksumLogError {}

/// Parses a checksum log into `(tick, checksum)` entries, sorted by tick.
///
/// The sort is stable, so repeated ticks keep their file order, and entries are
/// not de-duplicated: [`first_divergence`] requires tick-ordered input and
/// handles repeated and missing ticks itself. Sorting here means a log merged
/// from several sources (or written out of order) is still compared correctly.
///
/// [`first_divergence`]: super::first_divergence
pub fn parse_checksum_log(source: &str) -> Result<Vec<Checksum>, ChecksumLogError> {
    let mut entries = Vec::new();
    for (index, raw) in source.lines().enumerate() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let error = |message: String| ChecksumLogError {
            line: index + 1,
            message,
        };
        let mut fields = line.split_whitespace();
        let tick = fields
            .next()
            .ok_or_else(|| error("missing tick".to_owned()))?;
        let checksum = fields
            .next()
            .ok_or_else(|| error("missing checksum".to_owned()))?;
        if fields.next().is_some() {
            return Err(error(format!("expected `tick checksum`, got {line:?}")));
        }
        let tick: u64 = tick
            .parse()
            .map_err(|_| error(format!("bad tick {tick:?}")))?;
        entries.push((tick, parse_checksum(checksum).map_err(error)?));
    }
    entries.sort_by_key(|(tick, _)| *tick);
    Ok(entries)
}

fn parse_checksum(field: &str) -> Result<u64, String> {
    match field.strip_prefix("0x") {
        Some(hex) => u64::from_str_radix(hex, 16).map_err(|_| format!("bad checksum {field:?}")),
        None => field.parse().map_err(|_| format!("bad checksum {field:?}")),
    }
}
