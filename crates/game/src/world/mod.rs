//! Playable RTS vertical slice, defined entirely in code.
//!
//! All simulation state is integer based. `f32` appears only in the
//! render/audio facing views ([`SpriteView`], [`GameEvent`]) and is produced at
//! the last possible moment. No file I/O, no wall-clock, no thread RNG.

mod ai;
mod buildings;
mod checksum;
mod combat;
mod commands;
mod components;
mod driver;
mod economy;
mod events;
mod fog;
mod identity;
mod map;
mod pathfinding;
mod persist;
mod production;
mod rts;
mod schedule;
mod scratch;
mod selection;
mod state;
mod systems;
mod units;
mod view;

#[cfg(test)]
mod tests;

use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};

use notmacro_engine::ecs::Ecs;
use notmacro_engine::ecs::EntityHandle as Entity;
use notmacro_engine::profiler::Profiler;
use notmacro_engine::sim::Simulation;

pub use ai::{AiManager, AiPlan, AiState, AiSub, AI_TEAM};
pub use buildings::{Building, BuildingKind};
pub use commands::{CommandBuffer, CommandInbox, PlayerCommand, DEFAULT_COMMAND_DELAY};
pub use economy::{Resources, TEAM_COUNT};
pub use events::{BuildEvent, GameEvent};
pub use identity::StableId;
pub use map::{TileKind, MAP_H, MAP_W, TILE_DIRT, TILE_GRASS, TILE_ROAD};
pub use production::ProductionOrder;
pub use rts::{AttackCooldown, Order, Projectile, Selected, Team, UnitKind};
pub use units::PLAYER_TEAM;
pub use view::{BuildingView, ProjectileView, SpriteView};

use components::ComponentGraph;
use pathfinding::FlowField;
use scratch::Scratch;

/// The result of the match as seen from the player's side.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GameOutcome {
    /// Neither HQ has been destroyed yet.
    #[default]
    Ongoing,
    /// The enemy HQ was destroyed.
    PlayerWon,
    /// The player HQ was destroyed.
    PlayerLost,
}

impl GameOutcome {
    /// Stable numeric code for hashing.
    pub fn code(self) -> u8 {
        match self {
            GameOutcome::Ongoing => 0,
            GameOutcome::PlayerWon => 1,
            GameOutcome::PlayerLost => 2,
        }
    }
}

/// Terrain and fog-of-war state.
///
/// Grouped so the map bitmaps that are always read and written together share
/// one field on [`Game`].
struct WorldState {
    tiles: Vec<u8>,
    visible: Vec<bool>,
    explored: Vec<bool>,
}

/// Team stockpiles and production queues.
struct EconomyState {
    resources: [Resources; TEAM_COUNT],
    queues: [VecDeque<ProductionOrder>; TEAM_COUNT],
}

/// Command inbox plus the log of commands it has already applied.
struct InputState {
    /// Single command inbox: every command is scheduled for a tick and applied
    /// once, in canonical order. The raw queue is private to the inbox.
    inbox: CommandInbox,
    /// Every command that has been applied, with the tick it ran on.
    log: Vec<(u64, PlayerCommand)>,
}

/// Cached pathfinding state.
struct PathState {
    /// Cached flow fields keyed by destination.
    ///
    /// `BTreeMap` (not `HashMap`): a canonical, process-independent iteration
    /// order even if a future system starts iterating the cache.
    flows: BTreeMap<(i32, i32), FlowField>,
    /// Insertion order of `flows`, used to evict the oldest field.
    order: Vec<(i32, i32)>,
    /// Multi-level component graph for long-range reachability/pathing.
    graph: ComponentGraph,
}

/// Game-owned stable entity identity.
struct IdentityState {
    /// Next stable id handed out at spawn.
    next_id: u64,
    /// Resolution index from persistent identity to runtime handle.
    index: BTreeMap<StableId, Entity>,
}

/// The complete deterministic game state.
///
/// Create once with [`Game::new`]. Each rendered frame, call
/// [`Game::advance`] with the frame delta, then [`Game::for_each_sprite`] to
/// draw and [`Game::drain_events`] to feed audio.
pub struct Game {
    sim: Simulation,
    ecs: Ecs,
    identity: IdentityState,
    world: WorldState,
    path: PathState,
    events: Vec<GameEvent>,
    build_events: Vec<BuildEvent>,
    economy: EconomyState,
    outcome: GameOutcome,
    input: InputState,
    /// Hierarchical AI controller for the opposing team.
    ai: AiManager,
    /// Reusable per-tick simulation buffers (never part of the hashed state).
    scratch: Scratch,
    /// Tick-keyed cache of the sorted render lists (never hashed).
    view_cache: RefCell<view::ViewCache>,
    /// Reused row buffers for [`Game::checksum`] (never hashed).
    checksum_scratch: RefCell<checksum::ChecksumScratch>,
    /// Wall-clock samples of each scheduled system (never hashed).
    ///
    /// Only the host debug overlay reads it; the simulation never observes the
    /// times, so determinism is unaffected.
    profiler: Profiler,
    /// Worker hint for the parallel row pass in [`Game::checksum`].
    ///
    /// Purely a performance knob: the checksum is identical for every value.
    checksum_workers: usize,
}

/// Runs `ticks` deterministic simulation ticks from `seed` and returns a hash
/// of the final state. Identical seeds always produce identical checksums.
pub fn run_headless_demo(seed: u64, ticks: usize) -> u64 {
    let mut game = Game::new(seed);
    for _ in 0..ticks {
        game.tick();
    }
    game.checksum()
}
