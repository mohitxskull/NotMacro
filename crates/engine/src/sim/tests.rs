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
    assert_eq!(a.tick, 60);
    assert_eq!(b.tick, 60);
    assert_eq!(a.accumulator(), b.accumulator());
    assert_eq!(a.next_u32(), b.next_u32());
}

#[test]
fn one_second_is_exactly_sixty_ticks() {
    // No epsilon: the integer accumulator makes 1.0 s exactly 60 ticks.
    let mut sim = Simulation::new(1);
    assert_eq!(sim.step_due_ticks(1.0), 60);
    assert_eq!(sim.tick, 60);
    assert_eq!(sim.accumulator_nanos(), 0);

    // 0.25 s (the frame clamp) is exactly 15 ticks.
    assert_eq!(sim.step_due_ticks(0.25), 15);
    assert_eq!(sim.tick, 75);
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
