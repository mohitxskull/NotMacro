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

impl Game {
    /// Builds a new seeded game procedurally: tilemap, two armies, starting
    /// buildings, fog and a cached path field toward the map centre.
    pub fn new(seed: u64) -> Self {
        let len = (MAP_W * MAP_H) as usize;
        let mut game = Self {
            sim: Simulation::new(seed),
            ecs: Ecs::new(),
            identity: IdentityState {
                next_id: 0,
                index: BTreeMap::new(),
            },
            world: WorldState {
                tiles: Vec::with_capacity(len),
                visible: vec![false; len],
                explored: vec![false; len],
            },
            path: PathState {
                flows: BTreeMap::new(),
                order: Vec::new(),
                graph: ComponentGraph::empty(),
            },
            events: Vec::new(),
            build_events: Vec::new(),
            economy: EconomyState {
                resources: [Resources::default(); TEAM_COUNT],
                queues: std::array::from_fn(|_| VecDeque::new()),
            },
            outcome: GameOutcome::Ongoing,
            input: InputState {
                inbox: CommandInbox::new(DEFAULT_COMMAND_DELAY),
                log: Vec::new(),
            },
            ai: AiManager::new(AI_TEAM),
            scratch: Scratch::new(),
            view_cache: RefCell::new(view::ViewCache::default()),
            checksum_scratch: RefCell::new(checksum::ChecksumScratch::default()),
            profiler: Profiler::new(),
            checksum_workers: checksum::default_workers(),
        };
        for pool in &mut game.economy.resources {
            pool.minerals = economy::STARTING_MINERALS;
        }
        game.generate_map();
        game.spawn_armies();
        game.spawn_starting_buildings();
        game.rebuild_path_graph();
        game.ensure_flow((MAP_W / 2, MAP_H / 2));
        game.rebuild_fog();
        game
    }

    /// Builds an empty world that is ready to receive a snapshot.
    ///
    /// Unlike [`Game::new`] this generates no map features, spawns no units or
    /// buildings, builds no path graph and stamps no fog: every one of those is
    /// either stored in the snapshot or rebuilt by [`Snapshot::restore`]. Use
    /// it as the restore target ([`Game::from_snapshot`]) instead of paying for
    /// a full procedural world and then throwing it away.
    ///
    /// The buffers are map-sized and zeroed so the value is still a valid
    /// (if empty) world if restore is never called.
    ///
    /// [`Snapshot::restore`]: notmacro_engine::persistence::Snapshot::restore
    pub fn empty(seed: u64) -> Self {
        let len = (MAP_W * MAP_H) as usize;
        Self {
            sim: Simulation::new(seed),
            ecs: Ecs::new(),
            identity: IdentityState {
                next_id: 0,
                index: BTreeMap::new(),
            },
            world: WorldState {
                tiles: vec![TILE_GRASS; len],
                visible: vec![false; len],
                explored: vec![false; len],
            },
            path: PathState {
                flows: BTreeMap::new(),
                order: Vec::new(),
                graph: ComponentGraph::empty(),
            },
            events: Vec::new(),
            build_events: Vec::new(),
            economy: EconomyState {
                resources: [Resources::default(); TEAM_COUNT],
                queues: std::array::from_fn(|_| VecDeque::new()),
            },
            outcome: GameOutcome::Ongoing,
            input: InputState {
                inbox: CommandInbox::new(DEFAULT_COMMAND_DELAY),
                log: Vec::new(),
            },
            ai: AiManager::new(AI_TEAM),
            scratch: Scratch::new(),
            view_cache: RefCell::new(view::ViewCache::default()),
            checksum_scratch: RefCell::new(checksum::ChecksumScratch::default()),
            profiler: Profiler::new(),
            checksum_workers: checksum::default_workers(),
        }
    }

    // --- Public state access ---------------------------------------------------

    /// The fixed-step clock and RNG (read-only).
    pub fn sim(&self) -> &Simulation {
        &self.sim
    }

    /// Mutable access to the clock/RNG. Integration should not need this, but
    /// it is available for deterministic scripting/tests.
    pub fn sim_mut(&mut self) -> &mut Simulation {
        &mut self.sim
    }

    /// The entity world (read-only).
    pub fn ecs(&self) -> &Ecs {
        &self.ecs
    }

    /// Mutable access to the entity world.
    pub fn ecs_mut(&mut self) -> &mut Ecs {
        &mut self.ecs
    }

    /// Current match outcome.
    pub fn outcome(&self) -> GameOutcome {
        self.outcome
    }

    /// Per-system wall-clock samples collected by the tick schedule.
    ///
    /// This is a host/debug facility: the simulation never reads it, so it has
    /// no effect on determinism or the checksum. Call
    /// [`Profiler::report`](notmacro_engine::profiler::Profiler::report) to get
    /// a sorted snapshot.
    pub fn profiler(&self) -> &Profiler {
        &self.profiler
    }

    // --- Commands --------------------------------------------------------------

    /// Queues `command` to be applied at the start of the next fixed tick.
    ///
    /// Commands apply in the order they were pushed. Input handlers never
    /// mutate the game directly; they go through this inbox so a session can be
    /// saved and replayed from its command log.
    pub fn push_command(&mut self, command: PlayerCommand) {
        // Scheduled at the current tick: the next drain (at or after it) runs it.
        self.input.inbox.schedule(self.sim.tick, command);
    }

    /// Every command applied so far, as `(tick, command)` in applied order.
    pub fn command_log(&self) -> &[(u64, PlayerCommand)] {
        &self.input.log
    }

    /// Commands queued but not yet applied, in application order.
    pub fn pending_commands(&self) -> impl Iterator<Item = PlayerCommand> + '_ {
        self.input.inbox.iter().copied()
    }

    /// Commands queued but not yet applied, with their scheduled tick.
    pub fn scheduled_commands(&self) -> impl Iterator<Item = (u64, PlayerCommand)> + '_ {
        self.input
            .inbox
            .scheduled()
            .map(|(tick, command)| (tick, *command))
    }

    /// Current input delay applied to local commands, in ticks.
    pub fn command_delay(&self) -> u64 {
        self.input.inbox.delay()
    }

    /// Changes the input delay applied to subsequently scheduled commands.
    pub fn set_command_delay(&mut self, delay: u64) {
        self.input.inbox.set_delay(delay);
    }

    /// Schedules a locally issued command through the input-delay inbox.
    ///
    /// Unlike [`Game::push_command`], which runs on the next tick, this is the
    /// lockstep-ready path: the command runs at `sim.tick + delay` so every peer
    /// can agree on its tick.
    pub fn push_local_command(&mut self, command: PlayerCommand) {
        self.input.inbox.push_local(self.sim.tick, command);
    }

    /// Tick a command pushed right now would run on.
    ///
    /// The replay records commands under this tick so playback re-applies them
    /// at exactly the same boundary. A zero delay still means "next tick",
    /// because the current tick's command phase has already run.
    pub fn next_command_tick(&self) -> u64 {
        self.input.inbox.scheduled_tick(self.sim.tick)
    }

    /// Starts a tick: runs the command phase and then the systems.
    fn run_tick(&mut self) {
        self.tick_systems();
    }

    // --- Frame / tick driving --------------------------------------------------

    /// Runs exactly one fixed tick of all gameplay systems.
    ///
    /// Prefer [`Game::advance`] in a frame loop; this is handy for tests and
    /// deterministic scripts. The tick counter is advanced by the same
    /// [`Simulation`] method the accumulator path uses, so manual stepping and
    /// frame-driven stepping cannot drift apart.
    pub fn tick(&mut self) {
        self.sim.force_tick();
        self.run_tick();
    }

    /// Advances the fixed clock by `dt_seconds` and runs all systems for each
    /// whole tick that became due. Returns the number of ticks run.
    ///
    /// The delta is clamped to [`notmacro_engine::sim::FixedClock::MAX_FRAME_SECONDS`] to
    /// avoid a huge catch-up burst after a stall. Ticks run one at a time so
    /// every system observes its own tick counter regardless of how the frame
    /// time was batched.
    pub fn advance(&mut self, dt_seconds: f64) -> u32 {
        self.advance_with(dt_seconds, |_| Vec::new())
    }

    /// Like [`Game::advance`], but queues the commands returned for each tick
    /// before running it. This is the playback path: the callback can feed a
    /// recorded command log back into a fresh game.
    pub fn advance_with<F>(&mut self, dt_seconds: f64, commands_for_tick: F) -> u32
    where
        F: FnMut(u64) -> Vec<PlayerCommand>,
    {
        self.advance_with_after_tick(dt_seconds, commands_for_tick, |_| {})
    }

    /// Like [`Game::advance_with`], but also runs `after_tick` once per tick,
    /// after that tick's systems have completed.
    ///
    /// This is the per-tick boundary hook: a frame that advances `N` ticks calls
    /// `after_tick` exactly `N` times, in tick order, so callers can record one
    /// checksum per simulation tick instead of one per rendered frame. The game
    /// passed to the callback is the state at the end of the tick that just ran.
    pub fn advance_with_after_tick<F, G>(
        &mut self,
        dt_seconds: f64,
        mut commands_for_tick: F,
        mut after_tick: G,
    ) -> u32
    where
        F: FnMut(u64) -> Vec<PlayerCommand>,
        G: FnMut(&Self),
    {
        let dt = dt_seconds.min(notmacro_engine::sim::FixedClock::MAX_FRAME_SECONDS);
        self.sim.accumulate(dt);
        let mut ran = 0;
        while self.sim.consume_tick() {
            let tick = self.sim.tick;
            for command in commands_for_tick(tick) {
                self.input.inbox.schedule(tick, command);
            }
            self.run_tick();
            after_tick(self);
            ran += 1;
        }
        ran
    }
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
