//! Deterministic state checksum.

use notmacro_engine::ecs::EntityHandle as Entity;
use notmacro_engine::ecs::{Health, Position};
use notmacro_engine::sim::StateHash;

use super::production;
use super::{
    AttackCooldown, Building, Game, Order, Projectile, Selected, Team, UnitKind, TEAM_COUNT,
};

/// Sorted, flat row of hashed unit state (one row per unit).
type UnitRow = (u64, i32, i32, i32, i32, u8, u8, u8, i32, i32);

impl Game {
    /// Hashes the entire deterministic state into a `u64` checksum.
    ///
    /// Iteration is always sorted by entity id, and only integer state is
    /// hashed, so identical seeds and tick counts yield identical values.
    pub fn checksum(&self) -> u64 {
        let mut hash = StateHash::new();
        hash.add_u64(self.sim.tick);
        hash.add_u64(self.sim.seed);
        // RNG consumption is observable state: same seed, same tick but a
        // different number of draws means the runs have diverged.
        hash.add_u64(self.sim.rng_state_fingerprint());
        hash.add_u32(self.tiles.len() as u32);
        for tile in &self.tiles {
            hash.add_u8(*tile);
        }

        let mut units: Vec<UnitRow> = self
            .ecs
            .query::<(
                Entity,
                &Position,
                &Health,
                &Team,
                &UnitKind,
                &Selected,
                &Order,
                &AttackCooldown,
            )>()
            .iter()
            .map(|(e, p, h, t, k, s, o, cd)| {
                let kind = if *k == UnitKind::Infantry { 0u8 } else { 1u8 };
                let (code, a, b) = order_code(o);
                (
                    e.to_bits().get(),
                    p.x,
                    p.y,
                    h.current,
                    h.max,
                    t.0,
                    kind,
                    u8::from(s.0),
                    code as i32 * 1_000_000 + a.clamp(-999_999, 999_999) * 10 + b.clamp(-9, 9),
                    cd.0 as i32,
                )
            })
            .collect();
        units.sort_by_key(|row| row.0);
        for row in units {
            hash.add_u64(row.0);
            hash.add_i32(row.1);
            hash.add_i32(row.2);
            hash.add_i32(row.3);
            hash.add_i32(row.4);
            hash.add_u8(row.5);
            hash.add_u8(row.6);
            hash.add_u8(row.7);
            hash.add_i32(row.8);
            hash.add_i32(row.9);
        }

        let mut projectiles: Vec<(u64, i32, i32, u32, i32, u8)> = self
            .ecs
            .query::<(Entity, &Position, &Projectile)>()
            .iter()
            .map(|(e, _p, proj)| {
                (
                    e.to_bits().get(),
                    proj.fx,
                    proj.fy,
                    proj.ttl,
                    proj.damage,
                    proj.team.0,
                )
            })
            .collect();
        projectiles.sort_by_key(|row| row.0);
        for row in projectiles {
            hash.add_u64(row.0);
            hash.add_i32(row.1);
            hash.add_i32(row.2);
            hash.add_u32(row.3);
            hash.add_i32(row.4);
            hash.add_u8(row.5);
        }

        let mut buildings: Vec<(u64, i32, i32, i32, i32, u8, u8)> = self
            .ecs
            .query::<(Entity, &Position, &Health, &Team, &Building)>()
            .iter()
            .map(|(e, p, h, t, b)| {
                (
                    e.to_bits().get(),
                    p.x,
                    p.y,
                    h.current,
                    h.max,
                    t.0,
                    b.kind.code(),
                )
            })
            .collect();
        buildings.sort_by_key(|row| row.0);
        for row in buildings {
            hash.add_u64(row.0);
            hash.add_i32(row.1);
            hash.add_i32(row.2);
            hash.add_i32(row.3);
            hash.add_i32(row.4);
            hash.add_u8(row.5);
            hash.add_u8(row.6);
        }

        for team in 0..TEAM_COUNT {
            hash.add_i32(self.resources[team].minerals);
            hash.add_u32(self.queues[team].len() as u32);
            for order in &self.queues[team] {
                hash.add_u8(production::kind_code(order.kind));
                hash.add_u32(order.remaining);
            }
        }
        hash.add_u8(self.outcome.code());

        // Full fog bitmaps, not just counts: two states with the same number of
        // visible/explored tiles but different tiles must hash differently.
        hash.add_u32(self.visible.len() as u32);
        for visible in &self.visible {
            hash.add_bool(*visible);
        }
        hash.add_u32(self.explored.len() as u32);
        for explored in &self.explored {
            hash.add_bool(*explored);
        }
        self.ai.hash_into(&mut hash);
        hash.finish()
    }
}

fn order_code(order: &Order) -> (u8, i32, i32) {
    match *order {
        Order::Idle => (0, 0, 0),
        Order::MoveTo { x, y } => (1, x, y),
        Order::Attack { entity } => (2, entity.to_bits().get() as i32, 0),
    }
}
