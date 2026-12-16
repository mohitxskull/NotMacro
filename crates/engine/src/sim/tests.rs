//! Clock, RNG, cadence and hash coverage for the simulation module.

use super::*;
use crate::persistence::PersistenceError;

#[test]
fn clock_is_fixed_and_deterministic() {
    let mut a = Simulation::new(7);
    let mut b = Simulation::new(7);
    a.advance(1.0, |s| {
        s.random_range::<u32, _>(0..1_000_000);
    });
    b.advance(1.0, |s| {
        s.random_range::<u32, _>(0..1_000_000);
    });
    // `advance` clamps to MAX_FRAME_SECONDS (0.25 s = 15 ticks).
    assert_eq!(a.tick, 15);
    assert_eq!(b.tick, 15);
    assert_eq!(a.accumulator(), b.accumulator());
    assert_eq!(a.next_u32(), b.next_u32());
}

#[test]
fn interpolation_alpha_tracks_the_accumulator_fraction() {
    let mut sim = Simulation::new(1);
    assert_eq!(sim.interpolation_alpha(), 0.0);
    // Half a tick of time leaves the accumulator half full.
    sim.accumulate(FixedClock::DT * 0.5);
    assert!((sim.interpolation_alpha() - 0.5).abs() < 1.0e-3);
    // A whole tick is pending: the fraction saturates until it is consumed.
    sim.accumulate(FixedClock::DT);
    assert_eq!(sim.interpolation_alpha(), 1.0);
    sim.consume_tick();
    assert!(
        (sim.interpolation_alpha() - 0.5).abs() < 1.0e-3,
        "consuming a tick leaves the half-tick remainder"
    );
    // An empty accumulator is zero again.
    sim.reset(1);
    assert_eq!(sim.interpolation_alpha(), 0.0);
}

#[test]
fn interpolation_alpha_is_a_pure_read() {
    let mut with = Simulation::new(4);
    let mut without = Simulation::new(4);
    for _ in 0..10 {
        with.step_due_ticks(FixedClock::DT);
        without.step_due_ticks(FixedClock::DT);
        let _ = with.interpolation_alpha();
        assert_eq!(with.tick, without.tick);
        assert_eq!(
            with.rng_state_fingerprint(),
            without.rng_state_fingerprint()
        );
    }
}

#[test]
fn one_second_is_exactly_sixty_ticks_when_accumulated() {
    // No epsilon: the integer accumulator makes 1.0 s exactly 60 ticks.
    let mut sim = Simulation::new(1);
    assert_eq!(sim.accumulate(1.0), 60);
    for _ in 0..60 {
        assert!(sim.consume_tick());
    }
    assert_eq!(sim.tick, 60);
    assert_eq!(sim.accumulator_nanos(), 0);
}

#[test]
fn step_and_advance_clamp_to_max_frame() {
    // 1.0 s would be 60 ticks, but the engine's stepping path clamps to
    // MAX_FRAME_SECONDS (0.25 s = 15 ticks) so a stalled frame cannot burst.
    let mut sim = Simulation::new(1);
    assert_eq!(sim.step_due_ticks(1.0), 15);
    assert_eq!(sim.tick, 15);

    // 0.25 s is exactly the clamp and exactly 15 ticks.
    assert_eq!(sim.step_due_ticks(0.25), 15);
    assert_eq!(sim.tick, 30);
    assert_eq!(sim.accumulator_nanos(), 0);
}

#[test]
fn huge_delta_is_clamped_and_cannot_overflow_the_tick_count() {
    // Before clamping this drained a saturated u64 accumulator (~1.8e10 ticks)
    // and overflowed the u32 tick count. It must now run one frame at most.
    let mut sim = Simulation::new(1);
    assert_eq!(sim.step_due_ticks(f64::MAX), 15);
    assert_eq!(sim.step_due_ticks(f64::INFINITY), 15);
    assert_eq!(
        sim.step_due_ticks(f64::NAN),
        0,
        "NaN is no time, not a frame"
    );
    assert_eq!(sim.tick, 30);

    let mut callbacks = 0;
    sim.advance(f64::MAX, |_| callbacks += 1);
    assert_eq!(callbacks, 15);
}

#[test]
fn sixty_small_steps_do_not_drift() {
    // 60 frames of 1/60 s must run exactly 60 ticks, not 59 or 61.
    let mut sim = Simulation::new(3);
    let mut ran = 0;
    for _ in 0..60 {
        ran += sim.step_due_ticks(1.0 / 60.0);
    }
    assert_eq!(ran, 60);
    assert_eq!(sim.tick, 60);
    // Each frame rounds to 16_666_667 ns, i.e. 20 accumulator units over a
    // tick; 60 frames leave far less than one tick behind.
    assert!(sim.accumulator_nanos() < 1000);
}

#[test]
fn accumulator_is_exact_integer_arithmetic() {
    let mut sim = Simulation::new(5);
    assert_eq!(sim.accumulate(0.5), 30);
    // Nothing is consumed yet: the due count is stable and repeatable.
    assert_eq!(sim.accumulate(0.0), 30);
    for _ in 0..30 {
        assert!(sim.consume_tick());
    }
    assert!(!sim.consume_tick());
    assert_eq!(sim.tick, 30);
    assert_eq!(sim.accumulator_nanos(), 0);
    // Negative / non-finite deltas are ignored.
    assert_eq!(sim.accumulate(f64::NAN), 0);
    assert_eq!(sim.accumulate(-1.0), 0);
}

#[test]
fn rng_fingerprint_tracks_consumption() {
    let mut a = Simulation::new(9);
    let mut b = Simulation::new(9);
    assert_eq!(a.rng_state_fingerprint(), b.rng_state_fingerprint());

    a.next_u32();
    assert_ne!(a.rng_state_fingerprint(), b.rng_state_fingerprint());
    assert_eq!(a.draws(), 1);

    b.next_u32();
    assert_eq!(a.rng_state_fingerprint(), b.rng_state_fingerprint());

    // A different tick or seed changes the fingerprint too.
    b.tick = 1;
    assert_ne!(a.rng_state_fingerprint(), b.rng_state_fingerprint());
    assert_ne!(
        Simulation::new(9).rng_state_fingerprint(),
        Simulation::new(10).rng_state_fingerprint()
    );

    // Reset clears the draw counter.
    a.reset(9);
    assert_eq!(a.draws(), 0);
}

#[test]
fn rng_fingerprint_tracks_exact_stream_position_and_reproduces() {
    let mut a = Simulation::new(21);
    let mut b = Simulation::new(21);
    assert_eq!(a.rng_state_fingerprint(), b.rng_state_fingerprint());

    // A range draw goes through the counting method and moves the
    // fingerprint; replaying the same call reproduces it exactly.
    let first = a.random_range::<u32, _>(0..1_000);
    assert_ne!(a.rng_state_fingerprint(), b.rng_state_fingerprint());
    let second = b.random_range::<u32, _>(0..1_000);
    assert_eq!(first, second);
    assert_eq!(a.rng_state_fingerprint(), b.rng_state_fingerprint());

    // The exact stream position is part of the fingerprint, not just the
    // draw counter: same seed/tick/draws but a different word position must
    // fingerprint differently.
    let state = a.rng_state();
    let mut shifted = Simulation::new(21);
    shifted.restore_rng_state(&RngState {
        word_pos: state.word_pos + 1,
        ..state
    });
    assert_eq!(shifted.draws(), a.draws());
    assert_ne!(shifted.rng_state_fingerprint(), a.rng_state_fingerprint());

    // A full sequence from the same seed is reproducible.
    let mut x = Simulation::new(77);
    let mut y = Simulation::new(77);
    let xs: Vec<u32> = (0..16).map(|_| x.random_range(0..10_000)).collect();
    let ys: Vec<u32> = (0..16).map(|_| y.random_range(0..10_000)).collect();
    assert_eq!(xs, ys);
    assert_eq!(x.rng_state(), y.rng_state());
}

#[test]
fn different_seeds_diverge() {
    let a = Simulation::new(1).next_u32();
    let mut sim = Simulation::new(2);
    assert_ne!(a, sim.next_u32());
}

#[test]
fn simulation_stream_is_keyed_and_reproducible() {
    let mut sim = Simulation::new(11);

    let a = sim.stream(1, 2).next_u64();
    // Same key at the same tick reproduces exactly.
    assert_eq!(a, sim.stream(1, 2).next_u64());
    // A different system, entity or tick yields a different sequence.
    assert_ne!(a, sim.stream(2, 2).next_u64());
    assert_ne!(a, sim.stream(1, 3).next_u64());
    sim.tick = 1;
    assert_ne!(a, sim.stream(1, 2).next_u64());
    // The global RNG is untouched by keyed streams.
    let mut other = Simulation::new(11);
    assert_eq!(sim.next_u32(), other.next_u32());
}

#[test]
fn rng_state_restore_replays_the_same_draws() {
    let mut sim = Simulation::new(42);
    for _ in 0..7 {
        sim.next_u32();
    }
    sim.advance(0.5, |s| {
        s.random_range::<u32, _>(0..1_000);
    });

    let state = sim.rng_state();
    let expected: Vec<u32> = (0..8).map(|_| sim.next_u32()).collect();

    // Move the generator and clock far away, then restore.
    for _ in 0..13 {
        sim.next_u32();
    }
    sim.advance(1.0, |s| {
        s.random_range::<u32, _>(0..1_000);
    });
    assert_ne!(sim.rng_state().word_pos, state.word_pos);

    sim.restore_rng_state(&state);
    assert_eq!(sim.rng_state(), state);
    assert_eq!(sim.draws(), state.draws);
    let actual: Vec<u32> = (0..8).map(|_| sim.next_u32()).collect();
    assert_eq!(actual, expected);
}

#[test]
fn rng_state_restore_truncates_an_out_of_range_word_pos() {
    let base = RngState {
        seed: 7,
        tick: 0,
        word_pos: 5,
        draws: 0,
    };
    let mut truncated = Simulation::new(base.seed);
    truncated.restore_rng_state(&RngState {
        word_pos: (1u128 << 68) + base.word_pos,
        ..base
    });
    let mut exact = Simulation::new(base.seed);
    exact.restore_rng_state(&base);
    assert_eq!(truncated.rng_state(), exact.rng_state());
}

#[test]
fn simulation_snapshot_round_trip_is_exact() {
    let mut sim = Simulation::new(0xDEAD_BEEF);
    sim.step_due_ticks(0.25);
    for _ in 0..5 {
        sim.next_u32();
    }

    let mut bytes = Vec::new();
    sim.snapshot(&mut bytes);
    let expected_state = sim.rng_state();
    let expected_next: Vec<u32> = (0..6).map(|_| sim.next_u32()).collect();

    // Diverge in every dimension the snapshot covers.
    sim.step_due_ticks(1.0);
    for _ in 0..9 {
        sim.next_u32();
    }

    sim.restore(&bytes).expect("valid simulation snapshot");
    assert_eq!(sim.rng_state(), expected_state);
    assert_eq!(sim.accumulator_nanos(), 0);
    let actual: Vec<u32> = (0..6).map(|_| sim.next_u32()).collect();
    assert_eq!(actual, expected_next);

    // Malformed or trailing input is rejected without changing state.
    let before = sim.rng_state();
    assert!(sim.restore(&bytes[..bytes.len() - 1]).is_err());
    let mut trailing = bytes.clone();
    trailing.push(0);
    assert_eq!(sim.restore(&trailing), Err(PersistenceError::TrailingBytes));
    assert_eq!(sim.rng_state(), before);
}

#[test]
fn snapshot_header_cross_checks_the_save_file() {
    use crate::persistence::SaveFile;

    let mut sim = Simulation::new(5);
    sim.step_due_ticks(0.1);
    let save = SaveFile::from_snapshot(sim.seed, sim.tick, &sim);

    let mut restored = Simulation::new(0);
    save.restore_into(&mut restored).expect("matching header");
    assert_eq!((restored.seed, restored.tick), (sim.seed, sim.tick));

    // A container header that disagrees with the payload is rejected.
    let mismatched = SaveFile::from_snapshot(sim.seed, sim.tick + 1, &sim);
    let mut target = Simulation::new(0);
    assert!(matches!(
        mismatched.restore_into(&mut target),
        Err(PersistenceError::HeaderMismatch { .. })
    ));
}

#[test]
fn snapshot_restore_rejects_out_of_range_fields_without_mutating() {
    let mut sim = Simulation::new(7);
    sim.accumulate(0.1); // leave buffered time in the accumulator
    let mut original = Vec::new();
    sim.snapshot(&mut original);
    let acc = sim.accumulator_nanos();
    let before = sim.rng_state();

    // acc_ns is the last u64 of the payload: an absurd value must be rejected
    // instead of later draining ~1.8e10 ticks.
    let mut bad_acc = original.clone();
    let tail = bad_acc.len() - 8;
    bad_acc[tail..].copy_from_slice(&u64::MAX.to_le_bytes());
    assert!(sim.restore(&bad_acc).is_err());
    assert_eq!(
        sim.accumulator_nanos(),
        acc,
        "failed restore changes nothing"
    );
    assert_eq!(sim.rng_state(), before);

    // word_pos is a 68-bit stream address; higher bits cannot round-trip.
    let mut bad_pos = original.clone();
    bad_pos[16..32].copy_from_slice(&(1u128 << 68).to_le_bytes());
    assert!(sim.restore(&bad_pos).is_err());
    assert_eq!(sim.rng_state(), before);

    // A valid payload still round-trips exactly, including the accumulator.
    let mut restored = Simulation::new(0);
    restored.restore(&original).expect("valid snapshot");
    assert_eq!(restored.accumulator_nanos(), acc);
    assert_eq!(restored.rng_state(), before);
}

#[test]
fn cadence_uses_the_full_u64_entity() {
    let cadence = Cadence::new(7);
    // 2^32 % 7 == 4, so truncating to u32 would wrongly merge these.
    assert_ne!(cadence.phase(3), cadence.phase(3 + (1u64 << 32)));
}

#[test]
fn cadence_covers_each_entity_once_per_period() {
    let cadence = Cadence::new(7);
    for entity in 0..50u64 {
        let due = (0..7u64).filter(|&t| cadence.is_due(t, entity)).count();
        assert_eq!(due, 1, "entity {entity} should run exactly once per period");
    }
}

#[test]
fn cadence_spreads_entities_across_ticks() {
    let cadence = Cadence::new(7);
    for tick in 0..7u64 {
        let due = (0..7u64).filter(|&e| cadence.is_due(tick, e)).count();
        assert_eq!(due, 1, "tick {tick} should handle one entity of each phase");
    }
}

#[test]
fn cadence_is_deterministic_and_phased() {
    let cadence = Cadence::new(5);
    assert_eq!(cadence.phase(0), 0);
    assert_eq!(cadence.phase(6), 1);
    assert_eq!(cadence.phase(6), cadence.phase(11));
    for entity in 0..100u64 {
        assert_eq!(cadence.is_due(3, entity), Cadence::new(5).is_due(3, entity));
    }
    // Ticks beyond the u32 range still work (deterministic wrap).
    let _ = cadence.is_due(u64::MAX, 9);
    // A zero period degrades to "every tick" instead of dividing by zero.
    let every = Cadence { period: 0 };
    assert!(every.is_due(0, 0));
    assert!(every.is_due(123, 456));
}
