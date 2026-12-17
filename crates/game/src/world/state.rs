//! Game construction and state accessors.

use super::*;

impl Game {
    /// Assembles the shared, map-sized scaffolding of a [`Game`].
    ///
    /// Both constructors use this: [`Game::new`] then generates the map and
    /// spawns content, while [`Game::empty`] leaves it ready for a snapshot
    /// restore. Keeping the struct literal in one place means a new field only
    /// has to be initialised once.
    fn assemble(seed: u64, tiles: Vec<u8>, visible: Vec<bool>, explored: Vec<bool>) -> Self {
        Self {
            sim: Simulation::new(seed),
            ecs: Ecs::new(),
            identity: IdentityState {
                next_id: 0,
                index: identity::StableIndex::with_capacity(identity::ID_SLOT_RESERVE),
            },
            world: WorldState {
                tiles,
                visible,
                explored,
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
        }
    }

    /// Builds a new seeded game procedurally: tilemap, two armies, starting
    /// buildings, fog and a cached path field toward the map centre.
    pub fn new(seed: u64) -> Self {
        let len = (MAP_W * MAP_H) as usize;
        let mut game = Self::assemble(
            seed,
            Vec::with_capacity(len),
            vec![false; len],
            vec![false; len],
        );
        for pool in &mut game.economy.resources {
            pool.set(economy::STARTING_MINERALS);
        }
        game.generate_map();
        // Static structures first: the shared placement grid then already
        // knows their tiles when the armies are placed, so no unit can start
        // on a building.
        game.spawn_starting_buildings();
        game.spawn_armies();
        debug_assert!(
            game.scratch.placement.rebuild(&game.ecs).is_empty(),
            "initial placement must not stack units or put one on a building"
        );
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
    /// [`Snapshot::restore`]: notmacro_engine::prelude::Snapshot::restore
    pub fn empty(seed: u64) -> Self {
        let len = (MAP_W * MAP_H) as usize;
        Self::assemble(
            seed,
            vec![TILE_GRASS; len],
            vec![false; len],
            vec![false; len],
        )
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

    /// Presentation interpolation fraction between fixed ticks, in `[0, 1]`.
    ///
    /// See `Simulation::interpolation_alpha`: it is derived from wall-clock
    /// time and is for rendering only. Passing it to the interpolated view
    /// iterators smooths motion on high-refresh displays without changing a
    /// single simulation value.
    pub fn interpolation_alpha(&self) -> f32 {
        self.sim.interpolation_alpha()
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
    /// [`Profiler::report`](notmacro_engine::prelude::Profiler::report) to get
    /// a sorted snapshot.
    pub fn profiler(&self) -> &Profiler {
        &self.profiler
    }
}
