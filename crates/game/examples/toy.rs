//! Independent application proof: a tiny non-RTS "bouncing balls" toy.
//!
//! Uses **only** `notmacro_engine::prelude` (ECS primitives, the deterministic
//! hash and the keyed RNG) and no `notmacro_game::world` type at all. This is
//! the metric 9/10 check: a different application can be built on the public
//! engine surface without the RTS.
//!
//! ```text
//! cargo run --release --example toy -p notmacro-game
//! ```
//!
//! It is intentionally headless: an application that does not need a window
//! never has to initialize graphics or audio.

use notmacro_engine::prelude::{Ecs, Position, SplitMix64, StateHash, Velocity};

/// Playfield size in tiles.
const WIDTH: i32 = 128;
const HEIGHT: i32 = 96;
/// Number of balls.
const BALLS: usize = 512;
/// Simulated steps.
const TICKS: usize = 600;
/// Fixed seed so the toy is reproducible.
const SEED: u64 = 0xB0_11CE;

fn main() {
    let mut ecs = Ecs::new();
    let mut rng = SplitMix64::new(SEED);
    let inside = |rng: &mut SplitMix64, span: i32| -> i32 { (rng.next_u64() % span as u64) as i32 };

    for _ in 0..BALLS {
        let x = inside(&mut rng, WIDTH);
        let y = inside(&mut rng, HEIGHT);
        let dx = if rng.next_u64().is_multiple_of(2) {
            1
        } else {
            -1
        };
        let dy = if rng.next_u64().is_multiple_of(2) {
            1
        } else {
            -1
        };
        ecs.spawn((Position::new(x, y), Velocity { dx, dy }));
    }

    for _ in 0..TICKS {
        // One integration step: move, then reflect at the walls.
        let query = ecs.query_mut::<(&mut Position, &mut Velocity)>();
        for (position, velocity) in query {
            position.x += velocity.dx;
            position.y += velocity.dy;
            if position.x <= 0 || position.x >= WIDTH {
                velocity.dx = -velocity.dx;
                position.x = position.x.clamp(0, WIDTH);
            }
            if position.y <= 0 || position.y >= HEIGHT {
                velocity.dy = -velocity.dy;
                position.y = position.y.clamp(0, HEIGHT);
            }
        }
    }

    // Deterministic fingerprint of the final world, independent of ECS order.
    let mut hash = StateHash::new();
    let mut rows: Vec<(i32, i32, i32, i32)> = Vec::new();
    for (position, velocity) in ecs.query::<(&Position, &Velocity)>().iter() {
        rows.push((position.x, position.y, velocity.dx, velocity.dy));
    }
    rows.sort_unstable();
    for (x, y, dx, dy) in rows {
        hash.add_i32(x);
        hash.add_i32(y);
        hash.add_i32(dx);
        hash.add_i32(dy);
    }

    println!("NotMacro toy: {BALLS} bouncing balls, {TICKS} ticks (engine prelude only)");
    println!("entities {}", ecs.len());
    println!("checksum {:#018x}", hash.finish());
}
