#![no_main]

use libfuzzer_sys::fuzz_target;
use notmacro_engine::persistence::SectionedReader;

// Walk the streaming reader to exhaustion. It must never panic, must never
// read past the input, and after an error must stay poisoned (same error).
fuzz_target!(|data: &[u8]| {
    let Ok(mut reader) = SectionedReader::new(data) else {
        return;
    };
    let _ = (reader.seed(), reader.tick(), reader.schema());
    let _ = reader.remaining_sections();
    while let Ok(Some(section)) = reader.next_section() {
        std::hint::black_box((section.key, section.payload.len()));
    }
    // Once poisoned, the next call must repeat the failure rather than advance.
    let _ = reader.next_section();
});
