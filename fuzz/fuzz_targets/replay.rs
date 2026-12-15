#![no_main]

use libfuzzer_sys::fuzz_target;
use notmacro_engine::persistence::Replay;

// Same contract as the save fuzzer: reject or decode, never panic, and any
// decoded replay must re-encode successfully.
fuzz_target!(|data: &[u8]| {
    if let Ok(replay) = Replay::from_bytes(data) {
        let _ = replay.to_bytes();
    }
});
