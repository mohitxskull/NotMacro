//! Human-readable and JSON rendering of a desync investigation.

use std::fmt::Write as _;

use super::{first_divergence, minimise, Checksum, Divergence};

/// A self-contained desync report: the first divergence plus the result of
/// minimising the command set that reproduces it.
///
/// Build it with [`DesyncReport::new`] and optionally
/// [`DesyncReport::with_minimisation`], then render with
/// [`DesyncReport::to_text`] or [`DesyncReport::to_json`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DesyncReport {
    /// The first divergent tick, or `None` when the logs agree.
    pub divergence: Option<Divergence>,
    /// Number of ticks the two logs had in common before the divergence.
    pub ticks_compared: usize,
    /// Size of the command list handed to minimisation.
    pub original_commands: usize,
    /// The remaining commands, rendered with `ToString`.
    pub remaining_commands: Vec<String>,
    /// Number of candidate command lists the predicate was called with.
    pub trials: usize,
    /// Whether the remaining commands still reproduce the divergence.
    pub reproduced: bool,
}

impl DesyncReport {
    /// Compares two checksum logs and captures the first divergence.
    pub fn new(expected: &[Checksum], actual: &[Checksum]) -> Self {
        Self {
            divergence: first_divergence(expected, actual),
            ticks_compared: common_ticks(expected, actual),
            ..Self::default()
        }
    }

    /// Delta-debugs `commands` against `reproduces` and records the result.
    ///
    /// The predicate has the same contract as [`minimise`]: it returns `true`
    /// when a candidate still reproduces the divergence.
    pub fn with_minimisation<T, F>(mut self, commands: &[T], reproduces: F) -> Self
    where
        T: Clone + ToString,
        F: FnMut(&[T]) -> bool,
    {
        let result = minimise(commands, reproduces);
        self.original_commands = commands.len();
        self.remaining_commands = result.commands.iter().map(ToString::to_string).collect();
        self.trials = result.trials;
        self.reproduced = result.reproduced;
        self
    }

    /// Whether any command minimisation was recorded.
    fn has_minimisation(&self) -> bool {
        self.original_commands > 0 || self.reproduced
    }

    /// Renders the report as a short human-readable block.
    pub fn to_text(&self) -> String {
        let mut out = String::from("desync forensics report\n");
        match self.divergence {
            Some(divergence) => {
                let _ = writeln!(
                    out,
                    "  first divergence: tick {} ({})",
                    divergence.tick,
                    divergence.kind.as_str()
                );
                let _ = writeln!(out, "    expected: {}", checksum_field(divergence.expected));
                let _ = writeln!(out, "    actual:   {}", checksum_field(divergence.actual));
            }
            None => {
                let _ = writeln!(out, "  no divergence: logs agree on all ticks");
            }
        }
        let _ = writeln!(out, "  ticks compared: {}", self.ticks_compared);
        if self.has_minimisation() {
            let _ = writeln!(
                out,
                "  commands: {} -> {} (reproduced: {}, trials: {})",
                self.original_commands,
                self.remaining_commands.len(),
                self.reproduced,
                self.trials
            );
            for command in &self.remaining_commands {
                let _ = writeln!(out, "    - {command}");
            }
        }
        out
    }

    /// Renders the report as a single-line JSON object.
    ///
    /// The schema is stable: `divergence` (object or `null`) with `tick`,
    /// `kind`, `expected`/`actual` (numbers or `null`), `ticks_compared`, and
    /// a `commands` object with `original`, `remaining`, `trials`,
    /// `reproduced` plus the `remaining_commands` string array.
    pub fn to_json(&self) -> String {
        let mut out = String::from("{");
        out.push_str("\"divergence\":");
        match self.divergence {
            Some(divergence) => {
                out.push_str("{\"tick\":");
                let _ = write!(out, "{}", divergence.tick);
                out.push_str(",\"kind\":");
                json_string(&mut out, divergence.kind.as_str());
                out.push_str(",\"expected\":");
                json_optional_u64(&mut out, divergence.expected);
                out.push_str(",\"actual\":");
                json_optional_u64(&mut out, divergence.actual);
                out.push('}');
            }
            None => out.push_str("null"),
        }
        let _ = write!(out, ",\"ticks_compared\":{}", self.ticks_compared);
        let _ = write!(
            out,
            ",\"commands\":{{\"original\":{},\"remaining\":{},\"trials\":{},\"reproduced\":{}}}",
            self.original_commands,
            self.remaining_commands.len(),
            self.trials,
            self.reproduced
        );
        out.push_str(",\"remaining_commands\":[");
        for (index, command) in self.remaining_commands.iter().enumerate() {
            if index > 0 {
                out.push(',');
            }
            json_string(&mut out, command);
        }
        out.push_str("]}");
        out
    }
}

/// Distinct ticks both logs record and agree on before the first divergence.
///
/// Mirrors [`first_divergence`]'s walk: repeated ticks count once, and a tick
/// only counts when both logs have it with the same checksum, so this is not
/// merely the shorter log's length.
fn common_ticks(expected: &[Checksum], actual: &[Checksum]) -> usize {
    let mut common = 0;
    let mut i = 0;
    let mut j = 0;
    while i < expected.len() && j < actual.len() {
        let (expected_tick, expected_hash) = expected[i];
        let (actual_tick, actual_hash) = actual[j];
        if expected_tick != actual_tick || expected_hash != actual_hash {
            break;
        }
        common += 1;
        while i < expected.len() && expected[i].0 == expected_tick {
            i += 1;
        }
        while j < actual.len() && actual[j].0 == actual_tick {
            j += 1;
        }
    }
    common
}

/// Formats an optional checksum for the text report.
fn checksum_field(value: Option<u64>) -> String {
    match value {
        Some(value) => format!("0x{value:016x}"),
        None => "-".to_owned(),
    }
}

fn json_optional_u64(out: &mut String, value: Option<u64>) {
    match value {
        Some(value) => {
            let _ = write!(out, "{value}");
        }
        None => out.push_str("null"),
    }
}

/// Appends `value` as a quoted, escaped JSON string.
fn json_string(out: &mut String, value: &str) {
    out.push('"');
    for character in value.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            control if control < '\u{20}' => {
                let _ = write!(out, "\\u{:04x}", control as u32);
            }
            other => out.push(other),
        }
    }
    out.push('"');
}
