#![no_main]

use libfuzzer_sys::fuzz_target;
use notmacro_engine::sim::Simulation;

// Snapshot restore is a decoder boundary: arbitrary bytes must be rejected
// without panicking and, on error, without mutating the simulation. A
// successful restore must be stable under a snapshot/restore round-trip.
fuzz_target!(|data: &[u8]| {
    let mut sim = Simulation::new(0x5EED_1234);
    let _ = sim.step_due_ticks(0.05);
    let _ = sim.next_u32();
    let _ = sim.next_u32();

    let mut before = Vec::new();
    sim.snapshot(&mut before);

    let restored = sim.restore(data).is_ok();

    let mut after = Vec::new();
    sim.snapshot(&mut after);
    if !restored {
        assert_eq!(before, after, "a rejected restore mutated the simulation");
        return;
    }

    // A successful restore is exactly re-encodable, and that encoding restores.
    let mut replay = Simulation::new(0);
    replay
        .restore(&after)
        .expect("snapshot of a restored state must restore");
    let mut replayed = Vec::new();
    replay.snapshot(&mut replayed);
    assert_eq!(after, replayed, "snapshot/restore is not stable");
});
