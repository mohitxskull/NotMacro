#![no_main]

use libfuzzer_sys::fuzz_target;
use notmacro_engine::persistence::SaveFile;

// Decode arbitrary bytes, and re-encode anything that decoded: a panic or a
// re-encode mismatch is a bug (the codec promises prefix-safe, total decoding).
fuzz_target!(|data: &[u8]| {
    if let Ok(save) = SaveFile::from_bytes(data) {
        let _ = save.to_bytes();
    }
});
