#![no_main]

use libfuzzer_sys::fuzz_target;
use notmacro_engine::forensics::{first_divergence, minimise, parse_checksum_log, DesyncReport};

// The checksum-log parser is a text decoder; the divergence report and
// minimiser then run over the attacker-controlled tick table (duplicates,
// huge ticks, reversed order). None of it may panic.
fuzz_target!(|data: &[u8]| {
    let Ok(source) = std::str::from_utf8(data) else {
        return;
    };
    let Ok(expected) = parse_checksum_log(source) else {
        return;
    };

    // Both sides are attacker-controlled; reversing breaks sortedness on purpose.
    let mut actual = expected.clone();
    actual.reverse();
    let report = DesyncReport::new(&expected, &actual);
    std::hint::black_box(report.to_text());
    std::hint::black_box(report.to_json());
    std::hint::black_box(first_divergence(&expected, &actual));
    std::hint::black_box(first_divergence(&actual, &expected));

    // Minimise with a cheap deterministic predicate (an external checker is not
    // available inside the fuzzer). Bound the input to keep this quadratic.
    if expected.len() <= 256 {
        let result = minimise(&expected, |candidate| {
            candidate.len() % 2 == 0 || candidate.first().is_some_and(|(tick, _)| tick % 3 == 0)
        });
        std::hint::black_box(result.trials);
    }
});
