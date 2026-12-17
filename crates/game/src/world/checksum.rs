//! Deterministic state checksum.

use notmacro_engine::prelude::{par_map_deterministic, Health, Position, StateHash, Velocity};

use super::production;
use super::{
    AttackCooldown, Building, CombatTarget, Game, MoveGoal, Order, Projectile, Selected, StableId,
    Team, UnitKind, TEAM_COUNT,
};

/// Sorted, flat row of hashed unit state (one row per unit).
///
/// The first field is the entity's [`StableId`], so the row is independent of
/// `hecs` handle reuse. The order is split into `(tag, a, b)` where `a`/`b` are
/// `i64` so a full `u64` stable id fits in `a` without truncation.
type UnitRow = (
    u64,
    i32,
    i32,
    i32,
    i32,
    u8,
    u8,
    u8,
    u8,
    i64,
    i64,
    u8,
    i64,
    i32,
    u8,
    i32,
    i32,
    u16,
);
/// Sorted, flat row of hashed projectile state.
///
/// The last two fields are the projectile's current velocity: it is applied to
/// `fx`/`fy` on the next tick when homing has no target, so it is authoritative.
type ProjectileRow = (u64, u64, i32, i32, u32, i32, u8, i32, i32);
/// Sorted, flat row of hashed building state.
type BuildingRow = (u64, i32, i32, i32, i32, u8, u8);

/// Plain, `Copy` per-unit snapshot that the parallel row pass maps over.
///
/// It is deliberately made of owned integers (plus the `Copy` [`Order`]) so the
/// input slice is `Sync` and the closure needs no borrow of the ECS.
type UnitInput = (
    u64,
    i32,
    i32,
    i32,
    i32,
    u8,
    u8,
    bool,
    Order,
    CombatTarget,
    MoveGoal,
    i32,
);

/// Worker hint used by [`Game::checksum`] unless overridden.
///
/// `1` takes the sequential path; any larger value runs the row transform on
/// the engine's shared job pool, whose width is the machine's parallelism, so
/// there are no per-call threads to cap. The checksum is identical for every
/// value.
pub(super) fn default_workers() -> usize {
    std::thread::available_parallelism()
        .map(|count| count.get())
        .unwrap_or(1)
}

/// Reusable buffers for [`Game::checksum`].
///
/// Owned by the game behind a `RefCell` (checksum takes `&self`) and cleared on
/// every call, so repeated checksums in a frame/tick loop reuse their capacity
/// instead of growing from zero.
#[derive(Default)]
pub(crate) struct ChecksumScratch {
    unit_inputs: Vec<UnitInput>,
    units: Vec<UnitRow>,
    projectiles: Vec<ProjectileRow>,
    buildings: Vec<BuildingRow>,
}

impl Game {
    /// Hashes the entire deterministic state into a `u64` checksum.
    ///
    /// Iteration is always sorted by entity id, and only integer state is
    /// hashed, so identical seeds and tick counts yield identical values.
    pub fn checksum(&self) -> u64 {
        self.checksum_with_workers(default_workers())
    }

    /// [`Game::checksum`] with an explicit worker hint.
    ///
    /// The row transform runs through
    /// [`par_map_deterministic`],
    /// which stores results by input index, so the returned hash is independent
    /// of the worker count (and of scheduling). Exposed so tests and soak runs
    /// can assert exactly that across worker counts.
    pub fn checksum_with_workers(&self, workers: usize) -> u64 {
        let mut hash = StateHash::new();
        hash.add_u64(self.sim.tick);
        hash.add_u64(self.sim.seed);
        // RNG consumption is observable state: same seed, same tick but a
        // different number of draws means the runs have diverged.
        //
        // The clock accumulator is deliberately *not* hashed: it is leftover
        // wall-clock time, and the simulation's tick counter is the only source
        // of truth (see `Simulation::interpolation_alpha`).
        hash.add_u64(self.sim.rng_state_fingerprint());
        // The identity counter is authoritative: it determines the ids of
        // entities spawned in the future, so two states that differ only here
        // will diverge.
        hash.add_u64(self.identity.next_id);
        hash.add_u32(self.world.tiles.len() as u32);
        for tile in &self.world.tiles {
            hash.add_u8(*tile);
        }

        let mut scratch = self.checksum_scratch.borrow_mut();
        let scratch = &mut *scratch;

        scratch.unit_inputs.clear();
        scratch.unit_inputs.extend(
            self.ecs
                .query::<(
                    &StableId,
                    &Position,
                    &Health,
                    &Team,
                    &UnitKind,
                    &Selected,
                    &Order,
                    &CombatTarget,
                    &MoveGoal,
                    &AttackCooldown,
                )>()
                .iter()
                .map(|(id, p, h, t, k, s, o, target, goal, cd)| {
                    let kind = if *k == UnitKind::Infantry { 0u8 } else { 1u8 };
                    (
                        id.get(),
                        p.x,
                        p.y,
                        h.current,
                        h.max,
                        t.0,
                        kind,
                        s.0,
                        *o,
                        *target,
                        *goal,
                        cd.0 as i32,
                    )
                }),
        );
        // The only parallel step: pure, per-input work written back by index.
        let rows = par_map_deterministic(
            &scratch.unit_inputs,
            workers,
            |_, &(id, x, y, current, max, team, kind, selected, order, target, goal, cooldown)| {
                let (tag, a, b) = order_fields(&order);
                let (target_tag, target_id) = combat_target_fields(&target);
                let (goal_tag, goal_x, goal_y) = move_goal_fields(&goal);
                (
                    id,
                    x,
                    y,
                    current,
                    max,
                    team,
                    kind,
                    u8::from(selected),
                    tag,
                    a,
                    b,
                    target_tag,
                    target_id,
                    cooldown,
                    goal_tag,
                    goal_x,
                    goal_y,
                    goal.blocked,
                )
            },
        );
        scratch.units.clear();
        scratch.units.extend(rows);
        scratch.units.sort_by_key(|row| row.0);
        for &row in &scratch.units {
            hash.add_u64(row.0);
            hash.add_i32(row.1);
            hash.add_i32(row.2);
            hash.add_i32(row.3);
            hash.add_i32(row.4);
            hash.add_u8(row.5);
            hash.add_u8(row.6);
            hash.add_u8(row.7);
            hash.add_u8(row.8);
            hash.add_i64(row.9);
            hash.add_i64(row.10);
            hash.add_u8(row.11);
            hash.add_i64(row.12);
            hash.add_i32(row.13);
            hash.add_u8(row.14);
            hash.add_i32(row.15);
            hash.add_i32(row.16);
            hash.add_u32(u32::from(row.17));
        }

        // Both the projectile and its target are stable identities, so the
        // hash is independent of runtime handle reuse.
        scratch.projectiles.clear();
        scratch.projectiles.extend(
            self.ecs
                .query::<(&StableId, &Position, &Projectile, Option<&Velocity>)>()
                .iter()
                .map(|(id, _p, proj, velocity)| {
                    // A projectile without a velocity component cannot move;
                    // hash it as zero rather than dropping the entity.
                    let (vx, vy) = velocity.map_or((0, 0), |v| (v.dx, v.dy));
                    (
                        id.get(),
                        proj.target.get(),
                        proj.fx,
                        proj.fy,
                        proj.ttl,
                        proj.damage,
                        proj.team.0,
                        vx,
                        vy,
                    )
                }),
        );
        scratch.projectiles.sort_by_key(|row| row.0);
        for &row in &scratch.projectiles {
            hash.add_u64(row.0);
            hash.add_u64(row.1);
            hash.add_i32(row.2);
            hash.add_i32(row.3);
            hash.add_u32(row.4);
            hash.add_i32(row.5);
            hash.add_u8(row.6);
            hash.add_i32(row.7);
            hash.add_i32(row.8);
        }

        scratch.buildings.clear();
        scratch.buildings.extend(
            self.ecs
                .query::<(&StableId, &Position, &Health, &Team, &Building)>()
                .iter()
                .map(|(id, p, h, t, b)| {
                    (id.get(), p.x, p.y, h.current, h.max, t.0, b.kind().code())
                }),
        );
        scratch.buildings.sort_by_key(|row| row.0);
        for &row in &scratch.buildings {
            hash.add_u64(row.0);
            hash.add_i32(row.1);
            hash.add_i32(row.2);
            hash.add_i32(row.3);
            hash.add_i32(row.4);
            hash.add_u8(row.5);
            hash.add_u8(row.6);
        }

        for team in 0..TEAM_COUNT {
            hash.add_i32(self.economy.resources[team].minerals());
            hash.add_u32(self.economy.queues[team].len() as u32);
            for order in &self.economy.queues[team] {
                hash.add_u8(production::kind_code(order.kind));
                hash.add_u32(order.remaining);
            }
        }

        // Buffered commands are authoritative state: the tick they run on, the
        // tie-breaking sequence and the full encoded command all change future
        // behaviour, so all three are hashed. `next_sequence` is included even
        // when no command is buffered because it orders future submissions.
        // The inbox delay is session configuration, not world state (it only
        // shifts commands submitted later), so it is not hashed.
        hash.add_u64(self.input.inbox.next_sequence());
        hash.add_u32(self.input.inbox.len() as u32);
        for (tick, sequence, command) in self.input.inbox.scheduled_entries() {
            hash.add_u64(tick);
            hash.add_u64(sequence);
            let bytes = command.to_bytes();
            hash.add_u32(bytes.len() as u32);
            for byte in bytes {
                hash.add_u8(byte);
            }
        }
        hash.add_u8(self.outcome.code());

        // Full fog bitmaps, not just counts: two states with the same number of
        // visible/explored tiles but different tiles must hash differently.
        hash.add_u32(self.world.visible.len() as u32);
        for visible in &self.world.visible {
            hash.add_bool(*visible);
        }
        hash.add_u32(self.world.explored.len() as u32);
        for explored in &self.world.explored {
            hash.add_bool(*explored);
        }
        self.ai.hash_into(&mut hash);
        hash.finish()
    }
}

/// Flattens an order into `(tag, a, b)` for hashing.
///
/// `a`/`b` are `i64` so a coordinate or the complete `u64` stable id fits. The
/// bit pattern is hashed, so no value is lost even for the sign bit. Tag `2` is
/// retired (the old `Attack` order) and never appears in live state.
fn order_fields(order: &Order) -> (u8, i64, i64) {
    match *order {
        Order::Idle => (0, 0, 0),
        Order::MoveTo { x, y } => (1, i64::from(x), i64::from(y)),
        Order::AttackMoveTo { x, y } => (3, i64::from(x), i64::from(y)),
        Order::Hold => (4, 0, 0),
    }
}

/// Flattens the formation goal's slot into `(tag, x, y)` for hashing.
///
/// The blocked counter is hashed separately: both steer future movement.
fn move_goal_fields(goal: &MoveGoal) -> (u8, i32, i32) {
    match goal.slot {
        None => (0, 0, 0),
        Some(slot) => (1, slot.x, slot.y),
    }
}

/// Flattens the combat target into `(tag, stable id)` for hashing.
fn combat_target_fields(target: &CombatTarget) -> (u8, i64) {
    match target.0 {
        None => (0, 0),
        Some(id) => (1, id.get() as i64),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_checksums_are_stable_and_reuse_their_buffers() {
        let game = Game::new(5);
        let first = game.checksum();
        let (units, projectiles, buildings) = {
            let scratch = game.checksum_scratch.borrow();
            (
                scratch.units.capacity(),
                scratch.projectiles.capacity(),
                scratch.buildings.capacity(),
            )
        };
        assert!(units > 0, "unit rows were collected");
        assert!(buildings > 0, "building rows were collected");

        let second = game.checksum();
        assert_eq!(first, second);
        let scratch = game.checksum_scratch.borrow();
        assert_eq!(scratch.units.capacity(), units);
        assert_eq!(scratch.projectiles.capacity(), projectiles);
        assert_eq!(scratch.buildings.capacity(), buildings);
    }
}
