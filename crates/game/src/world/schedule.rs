//! The fixed-tick system schedule.
//!
//! One tick runs queued commands first (in [`Game::tick_systems`]), then every
//! entry below in order. The order is load-bearing:
//!
//! 1. `economy`        - HQ income on period boundaries
//! 2. `production`     - advance queues, spawn finished units
//! 3. `ai`             - hierarchical decisions (staggered by cadence)
//! 4. `build_occupancy`- tile occupancy before movement
//! 5. `movement`       - apply move/attack-chase steps
//! 6. `build_spatial_grid` - broadphase after movement, before combat
//! 7. `combat`         - target acquisition, projectiles, damage
//! 8. `cleanup`        - despawn dead entities, emit events
//! 9. `outcome`        - HQ win/lose check
//! 10. `fog`           - incremental visibility update
//!
//! The schedule is data, not a hand-written call list, so the order can be
//! asserted in tests and reviewed in one place.

use super::Game;

/// One scheduled system.
pub(super) struct ScheduledSystem {
    /// Stable name, used by tests and documentation.
    pub(super) name: &'static str,
    /// The system to run.
    pub(super) run: fn(&mut Game),
}

/// Every system run by one tick, in execution order.
pub(super) const SCHEDULE: &[ScheduledSystem] = &[
    ScheduledSystem {
        name: "economy",
        run: Game::economy_system,
    },
    ScheduledSystem {
        name: "production",
        run: Game::production_system,
    },
    ScheduledSystem {
        name: "ai",
        run: Game::ai_system,
    },
    ScheduledSystem {
        name: "build_occupancy",
        run: Game::build_occupancy,
    },
    ScheduledSystem {
        name: "movement",
        run: Game::movement_system,
    },
    ScheduledSystem {
        name: "build_spatial_grid",
        run: Game::build_spatial_grid,
    },
    ScheduledSystem {
        name: "combat",
        run: Game::combat_system,
    },
    ScheduledSystem {
        name: "cleanup",
        run: Game::cleanup_system,
    },
    ScheduledSystem {
        name: "outcome",
        run: Game::outcome_system,
    },
    ScheduledSystem {
        name: "fog",
        run: Game::update_fog,
    },
];

/// Runs every scheduled system once, in order, timing each one.
///
/// The profiler is moved out of the game for the duration of the schedule so a
/// scope can borrow it while the systems borrow the game mutably; it is put
/// back afterwards. Timing is host-only state and never enters the simulation
/// or the checksum.
pub(super) fn run_all(game: &mut Game) {
    let profiler = std::mem::take(&mut game.profiler);
    for system in SCHEDULE {
        debug_assert!(!system.name.is_empty(), "scheduled systems must be named");
        let _scope = profiler.scope(system.name);
        (system.run)(game);
    }
    game.profiler = profiler;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_all_profiles_every_scheduled_system() {
        let mut game = Game::new(3);
        game.tick();

        let report = game.profiler().report();
        for system in SCHEDULE {
            let sample = report
                .iter()
                .find(|sample| sample.name == system.name)
                .unwrap_or_else(|| panic!("system {:?} was not profiled", system.name));
            assert_eq!(sample.calls, 1, "system {:?}", system.name);
        }
    }

    #[test]
    fn schedule_order_is_explicit_and_stable() {
        let names: Vec<&str> = SCHEDULE.iter().map(|system| system.name).collect();
        assert_eq!(
            names,
            [
                "economy",
                "production",
                "ai",
                "build_occupancy",
                "movement",
                "build_spatial_grid",
                "combat",
                "cleanup",
                "outcome",
                "fog",
            ]
        );
    }
}
