//! Unit production: costs, build times, per-team queues and spawning.

use std::collections::VecDeque;

use notmacro_engine::prelude::{Ecs, Position};

use super::buildings::{self, BuildingKind};
use super::economy::{Resources, TEAM_COUNT};
use super::events::BuildEvent;
use super::{Game, UnitKind};

/// Mineral cost of one infantry.
pub const INFANTRY_COST: i32 = 20;
/// Mineral cost of one tank.
pub const TANK_COST: i32 = 50;
/// Ticks to build one infantry.
pub const INFANTRY_BUILD_TICKS: u32 = 60;
/// Ticks to build one tank.
pub const TANK_BUILD_TICKS: u32 = 120;
/// Maximum queued orders per team.
pub const MAX_QUEUE: usize = 5;

/// Result of trying to queue one unit.
///
/// Returned by [`Game::queue_unit`] and the AI's shared queue helper. A
/// rejection is also published on the presentation-facing
/// [`BuildEvent`] stream so the HUD can explain it; it never changes
/// simulation state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QueueOutcome {
    /// The order was paid for and appended to the queue.
    Queued,
    /// The team has no living barracks.
    NoBarracks,
    /// The team's queue already holds [`MAX_QUEUE`] orders.
    QueueFull,
    /// The team cannot pay the unit's cost.
    InsufficientMinerals,
}

/// One queued unit, counting down in ticks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProductionOrder {
    pub kind: UnitKind,
    pub remaining: u32,
}

/// Mineral cost for a unit kind.
pub fn unit_cost(kind: UnitKind) -> i32 {
    match kind {
        UnitKind::Infantry => INFANTRY_COST,
        UnitKind::Tank => TANK_COST,
    }
}

/// Build time for a unit kind, in ticks.
pub fn build_ticks(kind: UnitKind) -> u32 {
    match kind {
        UnitKind::Infantry => INFANTRY_BUILD_TICKS,
        UnitKind::Tank => TANK_BUILD_TICKS,
    }
}

/// Stable numeric code for hashing and event payloads.
pub(super) fn kind_code(kind: UnitKind) -> u8 {
    match kind {
        UnitKind::Infantry => 0,
        UnitKind::Tank => 1,
    }
}

impl Game {
    /// Queues one unit for `team`.
    ///
    /// Rejects with [`QueueOutcome::NoBarracks`] when the team has no
    /// barracks, [`QueueOutcome::QueueFull`] when its queue is full, or
    /// [`QueueOutcome::InsufficientMinerals`] when it cannot afford the unit.
    /// Costs are paid up front only on [`QueueOutcome::Queued`].
    pub fn queue_unit(&mut self, team: u8, kind: UnitKind) -> QueueOutcome {
        queue_unit_in(
            &self.ecs,
            &mut self.economy.queues,
            &mut self.economy.resources,
            &mut self.build_events,
            team,
            kind,
        )
    }

    /// Cancels the front order for `team`, refunding exactly what was paid.
    ///
    /// Only the order currently being built is removed: orders queued behind
    /// it keep their place and their paid cost. Returns `false` and does
    /// nothing when the queue is empty or the team is unknown, so a cancel
    /// command can never panic on an empty queue.
    pub fn cancel_production(&mut self, team: u8) -> bool {
        let index = team as usize;
        let Some(queue) = self.economy.queues.get_mut(index) else {
            return false;
        };
        let Some(order) = queue.pop_front() else {
            return false;
        };
        if let Some(pool) = self.economy.resources.get_mut(index) {
            pool.add(unit_cost(order.kind));
        }
        self.build_events.push(BuildEvent::ProductionCancelled {
            team,
            kind: order.kind,
        });
        true
    }

    /// Number of living barracks owned by `team`.
    pub fn barracks_count(&self, team: u8) -> usize {
        self.building_count_kind(team, BuildingKind::Barracks)
    }

    /// Whether `team` has paid orders but no barracks left to advance them.
    ///
    /// The orders stay queued (and paid for) until a barracks is rebuilt; this
    /// read-only query lets the HUD say so without hashing any extra state.
    pub fn production_blocked(&self, team: u8) -> bool {
        self.queue_len(team) > 0 && self.barracks_count(team) == 0
    }

    /// Number of orders waiting in `team`'s queue.
    pub fn queue_len(&self, team: u8) -> usize {
        self.economy
            .queues
            .get(team as usize)
            .map_or(0, |queue| queue.len())
    }

    /// The order currently being built for `team`, if any.
    pub fn production_progress(&self, team: u8) -> Option<ProductionOrder> {
        self.economy
            .queues
            .get(team as usize)
            .and_then(|queue| queue.front().copied())
    }

    /// Advances every team's queue by one tick and spawns finished units.
    pub(super) fn production_system(&mut self) {
        for team in 0..TEAM_COUNT {
            if self.building_count_kind(team as u8, BuildingKind::Barracks) == 0 {
                continue;
            }
            let mut finished = false;
            if let Some(order) = self.economy.queues[team].front_mut() {
                order.remaining = order.remaining.saturating_sub(1);
                finished = order.remaining == 0;
            }
            if !finished {
                continue;
            }
            let origin = match self.first_building(team as u8, BuildingKind::Barracks) {
                Some((_, origin)) => origin,
                // The barracks vanished this tick: leave the order queued.
                None => continue,
            };
            let spawn = match self.free_spawn_near(origin) {
                Some(spawn) => spawn,
                // Every tile is taken: keep the finished (already paid) order
                // queued instead of stacking a unit on an occupied tile.
                None => continue,
            };
            let order = match self.economy.queues[team].pop_front() {
                Some(order) => order,
                None => continue,
            };
            let entity = self.spawn_unit_at(team as u8, order.kind, spawn);
            if !self.scratch.placement.place_unit(entity, spawn) {
                debug_assert!(false, "production spawned onto an occupied tile");
            }
            self.build_events.push(BuildEvent::UnitProduced {
                team: team as u8,
                x: spawn.x as f32,
                y: spawn.y as f32,
                kind: kind_code(order.kind),
            });
        }
    }

    /// Nearest tile around `origin` that is free for a unit.
    ///
    /// Uses the shared [`Placement`](super::placement::Placement) grid, which
    /// includes buildings and every unit, so production cannot stack a unit on
    /// the barracks, another structure or another unit. The search covers the
    /// whole map; `None` means every tile is occupied, so the caller keeps the
    /// finished (already paid) order queued instead of stacking.
    fn free_spawn_near(&mut self, origin: Position) -> Option<Position> {
        self.build_occupancy();
        self.scratch.placement.free_tile_near(origin)
    }
}

/// Queues one unit for `team`, shared by [`Game`] and the AI's disjoint view.
///
/// Rejects with [`QueueOutcome::NoBarracks`] when the team has no barracks,
/// [`QueueOutcome::QueueFull`] when the queue is full, or
/// [`QueueOutcome::InsufficientMinerals`] when the team cannot afford the unit.
/// Costs are paid up front only on [`QueueOutcome::Queued`]. Every rejection is
/// also published as a [`BuildEvent::QueueRejected`] (presentation only).
pub(crate) fn queue_unit_in(
    ecs: &Ecs,
    queues: &mut [VecDeque<ProductionOrder>; TEAM_COUNT],
    resources: &mut [Resources; TEAM_COUNT],
    build_events: &mut Vec<BuildEvent>,
    team: u8,
    kind: UnitKind,
) -> QueueOutcome {
    let index = team as usize;
    let Some(queue) = queues.get_mut(index) else {
        // An unknown team has no barracks; there is nothing to index either.
        return QueueOutcome::NoBarracks;
    };
    let reject = |build_events: &mut Vec<BuildEvent>, outcome| {
        build_events.push(BuildEvent::QueueRejected {
            team,
            reason: outcome,
            kind,
        });
        outcome
    };
    if buildings::count_buildings_of_kind(ecs, team, BuildingKind::Barracks) == 0 {
        return reject(build_events, QueueOutcome::NoBarracks);
    }
    if queue.len() >= MAX_QUEUE {
        return reject(build_events, QueueOutcome::QueueFull);
    }
    let cost = unit_cost(kind);
    if !resources
        .get(index)
        .is_some_and(|pool| pool.can_afford(cost))
    {
        return reject(build_events, QueueOutcome::InsufficientMinerals);
    }
    resources[index].spend(cost);
    queue.push_back(ProductionOrder {
        kind,
        remaining: build_ticks(kind),
    });
    build_events.push(BuildEvent::UnitQueued {
        team,
        kind: kind_code(kind),
    });
    QueueOutcome::Queued
}
