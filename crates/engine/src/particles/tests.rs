//! Pooling, lifetime, emission and colour coverage for the particle system.

use super::*;

fn emitter() -> Emitter {
    Emitter {
        count: 3,
        speed: Range::point(50.0),
        life: Range::point(0.5),
        size: Range::point(4.0),
        spin: Range::point(1.0),
        spread: 0.0,
        ..Emitter::DEFAULT
    }
}

#[test]
fn pool_caps_and_recycles() {
    let mut particles = Particles::new(4, 7);
    assert_eq!(particles.capacity(), 4);
    assert!(particles.is_empty());

    // Far more particles than slots: the ring recycles, it never grows.
    particles.spawn_burst(&emitter(), 10.0, 20.0, 10);
    assert_eq!(particles.capacity(), 4);
    assert_eq!(particles.len(), 4);

    // More spawns stay capped.
    particles.spawn_burst(&emitter(), 0.0, 0.0, 9);
    assert_eq!(particles.capacity(), 4);
    assert_eq!(particles.len(), 4);

    // Once everything expires the slots are free again.
    particles.update(MAX_DT);
    for _ in 0..20 {
        particles.update(MAX_DT);
    }
    assert!(particles.is_empty());
    particles.spawn_burst(&emitter(), 1.0, 1.0, 2);
    assert_eq!(particles.len(), 2);
}

#[test]
fn lifetime_expires_particles() {
    let mut particles = Particles::new(8, 1);
    let short = Emitter {
        life: Range::point(0.5),
        ..emitter()
    };
    particles.spawn_burst(&short, 0.0, 0.0, 3);
    assert_eq!(particles.len(), 3);

    particles.update(0.05);
    assert_eq!(particles.len(), 3, "not expired yet");

    // `update` clamps long deltas, so advance in bounded steps until the
    // 0.5 s lifetime is spent.
    let mut steps = 0;
    while !particles.is_empty() && steps < 100 {
        particles.update(MAX_DT);
        steps += 1;
    }
    assert!(particles.is_empty(), "lifetime eventually expires");
}

#[test]
fn burst_spawns_exactly_n() {
    let mut particles = Particles::new(64, 3);
    particles.spawn_burst(&emitter(), 5.0, 6.0, 5);
    assert_eq!(particles.len(), 5);

    particles.emit(&emitter(), 0.0, 0.0);
    assert_eq!(particles.len(), 8, "emit uses emitter.count");
}

#[test]
fn deterministic_given_a_seeded_rng() {
    let mut a = Particles::new(16, 42);
    let mut b = Particles::new(16, 42);
    a.spawn_burst(&emitter(), 1.0, 2.0, 6);
    b.spawn_burst(&emitter(), 1.0, 2.0, 6);
    let a_particles: Vec<Particle> = a.iter().copied().collect();
    let b_particles: Vec<Particle> = b.iter().copied().collect();
    assert_eq!(a_particles, b_particles);

    // A different presentation seed diverges.
    let mut c = Particles::new(16, 43);
    c.spawn_burst(&emitter(), 1.0, 2.0, 6);
    let c_particles: Vec<Particle> = c.iter().copied().collect();
    assert_ne!(a_particles, c_particles);
}

#[test]
fn update_clamps_delta() {
    let mut particles = Particles::new(4, 9);
    particles.spawn_burst(&emitter(), 0.0, 0.0, 1);
    let before = particles.iter().next().copied().unwrap();

    // Non-finite and negative deltas are ignored.
    particles.update(f32::NAN);
    particles.update(-1.0);
    let after_ignored = particles.iter().next().copied().unwrap();
    assert_eq!(before.life, after_ignored.life);

    // A huge delta only advances by MAX_DT.
    particles.update(1000.0);
    let after_huge = particles.iter().next().copied().unwrap();
    let expected = before.life - MAX_DT;
    assert!((after_huge.life - expected).abs() < 1e-5);
}

#[test]
fn continuous_emission_carries_the_remainder() {
    let mut particles = Particles::new(32, 5);
    let mut accumulator = 0.0;
    let stream = Emitter {
        rate: 10.0,
        ..emitter()
    };
    // 10/s over 0.05 s is half a particle: nothing yet.
    assert_eq!(
        particles.emit_continuous(&stream, 0.0, 0.0, 0.05, &mut accumulator),
        0
    );
    // Another half completes one particle.
    assert_eq!(
        particles.emit_continuous(&stream, 0.0, 0.0, 0.05, &mut accumulator),
        1
    );
    assert_eq!(particles.len(), 1);
    assert!(accumulator.abs() < 1e-6);
}

#[test]
fn live_count_tracks_recycling_and_expiry() {
    let mut particles = Particles::new(3, 13);
    particles.spawn_burst(&emitter(), 0.0, 0.0, 2);
    assert_eq!(particles.len(), 2);
    // Overwriting a live slot must not increase the count past capacity.
    particles.spawn_burst(&emitter(), 0.0, 0.0, 4);
    assert_eq!(particles.len(), 3);

    // A zero-lifetime spawn is dead immediately and must not be counted.
    let instant = Emitter {
        life: Range::point(0.0),
        ..emitter()
    };
    let mut always_dead = Particles::new(2, 17);
    always_dead.spawn_burst(&instant, 0.0, 0.0, 2);
    assert!(always_dead.is_empty());

    particles.clear();
    assert_eq!(particles.len(), 0);
    assert!(particles.is_empty());
}

#[test]
fn age_and_colour_interpolate() {
    let mut particles = Particles::new(1, 11);
    let emitter = Emitter {
        // Half of MAX_DT's lifetime, so one clamped step is exactly mid-life.
        life: Range::point(MAX_DT * 2.0),
        color: [1.0, 0.0, 0.0, 1.0],
        end_color: [0.0, 0.0, 1.0, 0.0],
        ..emitter()
    };
    particles.spawn_burst(&emitter, 0.0, 0.0, 1);
    let birth = particles.iter().next().copied().unwrap();
    assert!(birth.age() <= 1e-6);
    assert_eq!(birth.current_color(), [1.0, 0.0, 0.0, 1.0]);

    particles.update(MAX_DT);
    let mid = particles.iter().next().copied().unwrap();
    let color = mid.current_color();
    assert!((color[0] - 0.5).abs() < 1e-5);
    assert!((color[2] - 0.5).abs() < 1e-5);
}
