//! Game construction and state accessors.

use super::*;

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
}
