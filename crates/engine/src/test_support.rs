//! Shared deterministic helpers for the engine's unit tests.
//!
//! Compiled only under `cfg(test)` so every test module uses one
//! implementation instead of copying the generator around.

/// Small deterministic xorshift generator (tests must not use a thread RNG).
pub(crate) fn xorshift64(state: &mut u64) -> u64 {
    let mut value = *state;
    value ^= value << 13;
    value ^= value >> 7;
    value ^= value << 17;
    *state = value;
    value
}

/// Applies a few random byte mutations to `base`.
pub(crate) fn mutate_bytes(base: &[u8], rng: &mut u64) -> Vec<u8> {
    let mut bytes = base.to_vec();
    for _ in 0..1 + xorshift64(rng) % 4 {
        match xorshift64(rng) % 5 {
            0 if !bytes.is_empty() => {
                let at = xorshift64(rng) as usize % bytes.len();
                bytes[at] = xorshift64(rng) as u8;
            }
            1 if !bytes.is_empty() => {
                let at = xorshift64(rng) as usize % bytes.len();
                bytes[at] ^= 1 << (xorshift64(rng) % 8);
            }
            2 => {
                let at = xorshift64(rng) as usize % (bytes.len() + 1);
                bytes.insert(at, xorshift64(rng) as u8);
            }
            3 if !bytes.is_empty() => {
                let at = xorshift64(rng) as usize % bytes.len();
                bytes.remove(at);
            }
            _ => {
                for _ in 0..xorshift64(rng) % 8 {
                    bytes.push(xorshift64(rng) as u8);
                }
            }
        }
    }
    bytes
}
