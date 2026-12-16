//! Forensics coverage with crafted diverging inputs.

use super::*;

#[test]
fn finds_the_earliest_checksum_mismatch() {
    let expected = [(0, 0x11), (1, 0x22), (2, 0x33)];
    let actual = [(0, 0x11), (1, 0x99), (2, 0x33)];
    let divergence = first_divergence(&expected, &actual).expect("logs differ");
    assert_eq!(divergence.tick, 1);
    assert_eq!(divergence.kind, DivergenceKind::ChecksumMismatch);
    assert_eq!(divergence.expected, Some(0x22));
    assert_eq!(divergence.actual, Some(0x99));
}

#[test]
fn a_dropped_tick_is_a_divergence() {
    let expected = [(0, 0x11), (1, 0x22), (2, 0x33)];
    let actual = [(0, 0x11), (2, 0x33)];
    let divergence = first_divergence(&expected, &actual).expect("logs differ");
    assert_eq!(divergence.tick, 1);
    assert_eq!(divergence.kind, DivergenceKind::MissingActual);
    assert_eq!(divergence.expected, Some(0x22));
    assert_eq!(divergence.actual, None);

    let extra = first_divergence(&actual, &expected).expect("logs differ");
    assert_eq!(extra.kind, DivergenceKind::MissingExpected);
    assert_eq!(extra.actual, Some(0x22));
}

#[test]
fn repeated_ticks_compare_only_the_first_entry() {
    let expected = [(0, 0x11), (0, 0x12), (1, 0x21), (1, 0x22)];
    let actual = [(0, 0x11), (0, 0x99), (1, 0x21), (1, 0x99)];
    assert_eq!(
        first_divergence(&expected, &actual),
        None,
        "later duplicates of an already compared tick are not divergences"
    );

    // A duplicate on one side only is not a missing tick either.
    let expected = [(0, 0x11), (1, 0x22), (1, 0x23)];
    let actual = [(0, 0x11), (1, 0x22)];
    assert_eq!(first_divergence(&expected, &actual), None);

    // A genuine mismatch in the first entry is still reported.
    let divergence = first_divergence(&[(0, 0x11), (0, 0x12)], &[(0, 0x13)]).unwrap();
    assert_eq!(divergence.tick, 0);
    assert_eq!(divergence.kind, DivergenceKind::ChecksumMismatch);
}

#[test]
fn identical_logs_have_no_divergence() {
    let log = [(0, 0x11), (1, 0x22)];
    assert_eq!(first_divergence(&log, &log), None);
    assert_eq!(first_divergence(&[], &[]), None);
}

#[test]
fn out_of_order_logs_are_sorted_before_comparison() {
    // Both logs describe the same ticks, but one is written newest-first.
    let expected = parse_checksum_log("5 0xaa\n1 0xbb\n0 0xcc\n").unwrap();
    let actual = parse_checksum_log("0 0xcc\n1 0xbb\n5 0xaa\n").unwrap();
    assert_eq!(expected, vec![(0, 0xcc), (1, 0xbb), (5, 0xaa)]);
    assert_eq!(
        first_divergence(&expected, &actual),
        None,
        "unsorted file order must not fabricate a divergence"
    );
}

#[test]
fn minimises_to_a_small_witness() {
    let commands: Vec<u32> = (0..20).collect();
    let result = minimise(&commands, |candidate| {
        candidate.contains(&3) && candidate.contains(&17)
    });
    assert!(result.reproduced);
    assert_eq!(result.commands, vec![3, 17]);
    assert!(result.trials > 0);
}

#[test]
fn minimise_keeps_the_input_when_it_does_not_reproduce() {
    let commands = vec![1, 2, 3];
    let result = minimise(&commands, |_| false);
    assert!(!result.reproduced);
    assert_eq!(result.commands, commands);
}

#[test]
fn minimise_returns_empty_when_nothing_is_needed() {
    let commands = vec![1, 2, 3];
    let result = minimise(&commands, |_| true);
    assert!(result.reproduced);
    assert!(result.commands.is_empty());
}

#[test]
fn report_renders_text_and_json() {
    let expected = [(0, 0x11), (1, 0x22)];
    let actual = [(0, 0x11), (1, 0x99)];
    let report = DesyncReport::new(&expected, &actual).with_minimisation(&[10, 20, 30], |_| true);

    let text = report.to_text();
    assert!(text.contains("tick 1"));
    assert!(text.contains("0x0000000000000022"));
    assert!(text.contains("0x0000000000000099"));

    let json = report.to_json();
    assert!(json.starts_with('{') && json.ends_with('}'));
    assert!(json.contains("\"tick\":1"));
    assert!(json.contains("\"kind\":\"checksum_mismatch\""));
    assert!(json.contains("\"expected\":34"));
    assert!(json.contains("\"actual\":153"));
    assert!(json.contains("\"reproduced\":true"));
    assert!(json.contains("\"remaining_commands\":[]"));
}

#[test]
fn ticks_compared_counts_only_shared_ticks_before_the_divergence() {
    let expected = [(0, 0x11), (1, 0x22), (2, 0x33)];
    let actual = [(0, 0x11), (2, 0x33), (3, 0x44)];
    let report = DesyncReport::new(&expected, &actual);
    assert_eq!(report.divergence.expect("logs differ").tick, 1);
    assert_eq!(
        report.ticks_compared, 1,
        "only tick 0 is shared before tick 1 diverges; min(len) would say 3"
    );

    let agreeing = DesyncReport::new(&expected, &expected);
    assert_eq!(agreeing.divergence, None);
    assert_eq!(agreeing.ticks_compared, expected.len());
}

#[test]
fn json_escapes_command_strings() {
    let report = DesyncReport::default()
        .with_minimisation(&["a\"b\nc\\d"], |candidate: &[&str]| !candidate.is_empty());
    let json = report.to_json();
    assert!(json.contains("a\\\"b\\nc\\\\d"), "{json}");
    assert!(!json.contains('\n'), "JSON stays on one line");
}

#[test]
fn parses_checksum_logs() {
    let log = parse_checksum_log("# header\n\n0 0x11\n1 34 # trailing\n2 0xdeadbeef\n")
        .expect("valid log");
    assert_eq!(log, vec![(0, 0x11), (1, 34), (2, 0xdeadbeef)]);
}

#[test]
fn rejects_malformed_checksum_logs_with_the_line_number() {
    assert_eq!(parse_checksum_log("0\n").unwrap_err().line, 1);
    assert_eq!(parse_checksum_log("\n7 nope\n").unwrap_err().line, 2);
    assert_eq!(parse_checksum_log("1 2 3\n").unwrap_err().line, 1);
    assert!(parse_checksum_log("x 1\n").is_err());
}
