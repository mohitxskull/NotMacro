use super::*;
use notmacro_engine::ecs::{Health, Position, Velocity};
use notmacro_engine::persistence::{PersistenceError, ReplayPlayer, ReplayRecorder, SaveFile};

#[test]
fn scratch_capacity_is_reused_across_ticks() {
    let mut game = Game::new(0x5EED);
    for _ in 0..30 {
        game.tick();
    }
    let checksum = game.checksum();

    // Warm the broadphase, then capture every bucket's capacity.
    game.build_spatial_grid();
    let buckets: Vec<usize> = game.scratch.spatial.iter().map(Vec::capacity).collect();
    let entries = game.scratch.spatial_entries.capacity();
    let occupancy_ptr = game.scratch.occupancy.as_ptr();

    // Rebuilding repeatedly must reuse the same allocations.
    for _ in 0..8 {
        game.build_spatial_grid();
        game.build_occupancy();
    }

    let buckets_after: Vec<usize> = game.scratch.spatial.iter().map(Vec::capacity).collect();
    assert_eq!(buckets, buckets_after, "spatial buckets were reallocated");
    assert_eq!(
        entries,
        game.scratch.spatial_entries.capacity(),
        "spatial entry list was reallocated"
    );
    assert_eq!(
        occupancy_ptr,
        game.scratch.occupancy.as_ptr(),
        "occupancy buffer was reallocated"
    );

    // Scratch work never touches hashed state.
    assert_eq!(game.checksum(), checksum);
}

#[test]
fn same_seed_produces_identical_checksum() {
    let a = run_headless_demo(0x1234_5678, 180);
    let b = run_headless_demo(0x1234_5678, 180);
    assert_eq!(a, b, "determinism violated: {a} != {b}");
}

#[test]
fn same_seed_with_economy_and_ai_is_deterministic() {
    let a = run_headless_demo(0xDEAD_BEEF, 360);
    let b = run_headless_demo(0xDEAD_BEEF, 360);
    assert_eq!(a, b, "determinism violated with new systems: {a} != {b}");
}

#[test]
fn different_seeds_produce_different_checksums() {
    let a = run_headless_demo(1, 60);
    let b = run_headless_demo(2, 60);
    assert_ne!(a, b);
}

#[test]
fn checksum_covers_rng_consumption_and_fog_contents() {
    let mut game = Game::new(0x2222);
    let base = game.checksum();

    // A same-seed game in the same state hashes identically.
    assert_eq!(Game::new(0x2222).checksum(), base);

    // Consuming one extra RNG draw (same seed, same tick) changes the hash.
    game.sim_mut().next_u32();
    let after_draw = game.checksum();
    assert_ne!(
        after_draw, base,
        "RNG consumption must be part of the state"
    );

    // Swap one explored tile for an unexplored one: the counts are identical,
    // so only a checksum over the full fog bitmaps can notice.
    let explored = game
        .explored
        .iter()
        .position(|v| *v)
        .expect("some tile is explored");
    let unexplored = game
        .explored
        .iter()
        .position(|v| !*v)
        .expect("some tile is unexplored");
    let explored_count = game.explored.iter().filter(|v| **v).count();
    game.explored[explored] = false;
    game.explored[unexplored] = true;
    assert_eq!(
        game.explored.iter().filter(|v| **v).count(),
        explored_count,
        "the swap must preserve the explored count"
    );
    assert_ne!(
        game.checksum(),
        after_draw,
        "fog contents (not just counts) must be hashed"
    );
}

#[test]
fn selection_and_move_orders_are_deterministic() {
    let mut game = Game::new(99);
    assert_eq!(game.unit_count(), 300);
    let selected = game.select_in_rect(80, 110, 120, 146);
    assert!(selected > 0);
    assert_eq!(game.issue_move(128, 128), selected);
    let expected = game.checksum();
    let mut other = Game::new(99);
    other.select_in_rect(80, 110, 120, 146);
    other.issue_move(128, 128);
    assert_eq!(other.checksum(), expected);
}

#[test]
fn combat_produces_events_and_casualties() {
    let mut game = Game::new(7);
    let mut events = 0usize;
    for _ in 0..240 {
        game.tick();
        events += game.drain_events().len();
    }
    assert!(events > 0, "no combat events were generated");
    assert!(game.unit_count() < 300, "no unit died in the demo");
}

#[test]
fn starting_buildings_exist_for_both_teams() {
    let game = Game::new(3);
    assert_eq!(game.building_count(PLAYER_TEAM), 2);
    assert_eq!(game.building_count(AI_TEAM), 2);
}

#[test]
fn economy_accrues_hq_income_on_period_boundaries() {
    let mut game = Game::new(42);
    let start = economy::STARTING_MINERALS;
    assert_eq!(game.resources(PLAYER_TEAM).minerals, start);

    for _ in 0..29 {
        game.tick();
    }
    assert_eq!(game.resources(PLAYER_TEAM).minerals, start);

    game.tick(); // tick 30: one HQ pays out
    assert_eq!(game.resources(PLAYER_TEAM).minerals, start + 5);

    for _ in 0..30 {
        game.tick(); // tick 60: second payout
    }
    assert_eq!(game.resources(PLAYER_TEAM).minerals, start + 10);
}

#[test]
fn production_queue_costs_and_completes() {
    let mut game = Game::new(5);
    let before = game.resources(PLAYER_TEAM).minerals;
    assert!(game.queue_unit(PLAYER_TEAM, UnitKind::Infantry));
    assert_eq!(
        game.resources(PLAYER_TEAM).minerals,
        before - production::INFANTRY_COST
    );
    assert_eq!(game.queue_len(PLAYER_TEAM), 1);

    let mut produced = false;
    for _ in 0..production::INFANTRY_BUILD_TICKS {
        game.tick();
        if game.drain_build_events().iter().any(
            |event| matches!(event, BuildEvent::UnitProduced { team, .. } if *team == PLAYER_TEAM),
        ) {
            produced = true;
        }
    }
    assert!(produced, "queued infantry never finished");
    assert_eq!(game.queue_len(PLAYER_TEAM), 0);
}

#[test]
fn queue_rejects_unaffordable_orders() {
    let mut game = Game::new(8);
    assert!(game.queue_unit(PLAYER_TEAM, UnitKind::Tank));
    assert!(game.queue_unit(PLAYER_TEAM, UnitKind::Tank));
    assert_eq!(
        game.resources(PLAYER_TEAM).minerals,
        economy::STARTING_MINERALS - 2 * production::TANK_COST
    );
    // Only 20 minerals left: a third tank is unaffordable, infantry is not.
    assert!(!game.queue_unit(PLAYER_TEAM, UnitKind::Tank));
    assert!(game.queue_unit(PLAYER_TEAM, UnitKind::Infantry));
    assert_eq!(game.resources(PLAYER_TEAM).minerals, 0);
    assert_eq!(game.queue_len(PLAYER_TEAM), 3);
}

#[test]
fn ai_is_deterministic_and_produces_units() {
    let mut a = Game::new(0xABCD);
    let mut b = Game::new(0xABCD);
    let mut ai_produced = false;
    for _ in 0..250 {
        a.tick();
        b.tick();
        if a.drain_build_events()
            .iter()
            .any(|event| matches!(event, BuildEvent::UnitProduced { team, .. } if *team == AI_TEAM))
        {
            ai_produced = true;
        }
    }
    assert!(ai_produced, "AI never produced a unit");
    for _ in 0..110 {
        a.tick();
        b.tick();
    }
    assert_eq!(a.checksum(), b.checksum());
}

fn zero_buildings(game: &mut Game, team: u8, kind: BuildingKind) {
    let targets: Vec<_> = game
        .ecs()
        .query::<(notmacro_engine::ecs::EntityHandle, &Building)>()
        .iter()
        .filter(|(_, building)| building.team == team && building.kind == kind)
        .map(|(entity, _)| entity)
        .collect();
    assert!(!targets.is_empty());
    for entity in targets {
        let max = game.ecs().get::<Health>(entity).unwrap().max;
        *game.ecs_mut().get_mut::<Health>(entity).unwrap() = Health { current: 0, max };
    }
}

#[test]
fn outcome_transitions_on_hq_destruction() {
    let mut game = Game::new(11);
    assert_eq!(game.outcome(), GameOutcome::Ongoing);
    zero_buildings(&mut game, PLAYER_TEAM, BuildingKind::Hq);
    game.tick();
    assert_eq!(game.outcome(), GameOutcome::PlayerLost);

    let mut game = Game::new(11);
    zero_buildings(&mut game, AI_TEAM, BuildingKind::Hq);
    game.tick();
    assert_eq!(game.outcome(), GameOutcome::PlayerWon);
}

#[test]
fn player_command_round_trips() {
    for command in [
        PlayerCommand::Select {
            x0: -3,
            y0: 4,
            x1: 250,
            y1: -9,
        },
        PlayerCommand::Move { x: 128, y: 64 },
        PlayerCommand::Queue {
            kind: UnitKind::Infantry,
        },
        PlayerCommand::Queue {
            kind: UnitKind::Tank,
        },
    ] {
        let bytes = command.to_bytes();
        assert_eq!(PlayerCommand::from_bytes(&bytes), Ok(command));
    }
    assert!(PlayerCommand::from_bytes(&[]).is_err());
    assert!(PlayerCommand::from_bytes(&[9]).is_err());
    assert!(PlayerCommand::from_bytes(&[2, 7]).is_err());
}

#[test]
fn commands_apply_in_order_at_tick_boundaries() {
    let mut game = Game::new(99);
    game.push_command(PlayerCommand::Select {
        x0: 80,
        y0: 110,
        x1: 120,
        y1: 146,
    });
    game.push_command(PlayerCommand::Move { x: 128, y: 128 });
    game.push_command(PlayerCommand::Queue {
        kind: UnitKind::Infantry,
    });

    // Nothing is applied until the next fixed tick.
    assert!(game.command_log().is_empty());
    assert_eq!(game.queue_len(PLAYER_TEAM), 0);

    game.tick();
    let log = game.command_log();
    assert_eq!(log.len(), 3);
    assert!(log.iter().all(|(tick, _)| *tick == 1));
    assert_eq!(game.queue_len(PLAYER_TEAM), 1);

    let moving = game
        .ecs()
        .query::<&Order>()
        .iter()
        .filter(|order| matches!(**order, Order::MoveTo { .. }))
        .count();
    assert!(moving > 0, "the move command found no selected units");

    // A later command is logged against the later tick.
    game.push_command(PlayerCommand::Queue {
        kind: UnitKind::Tank,
    });
    game.tick();
    assert_eq!(game.command_log().last().map(|(tick, _)| *tick), Some(2));
}

#[test]
fn save_and_load_reproduce_checksum() {
    let mut game = Game::new(0x1234);
    game.push_command(PlayerCommand::Select {
        x0: 80,
        y0: 110,
        x1: 120,
        y1: 146,
    });
    game.tick();
    game.push_command(PlayerCommand::Move { x: 128, y: 128 });
    for _ in 0..40 {
        game.tick();
    }
    // Capture a command that is queued but not yet applied.
    game.push_command(PlayerCommand::Queue {
        kind: UnitKind::Tank,
    });

    let save = SaveFile::from_snapshot(game.sim().seed, game.sim().tick, &game);
    let mut loaded = Game::new(2);
    save.restore_into(&mut loaded).expect("valid snapshot");

    assert_eq!(loaded.checksum(), game.checksum());
    assert_eq!(loaded.command_log(), game.command_log());

    // Pending commands replay identically too.
    game.tick();
    loaded.tick();
    assert_eq!(loaded.checksum(), game.checksum());
}

/// Canonical dump of every live entity and every component it carries.
///
/// Includes the raw bits of embedded entity references (`Order::Attack` and
/// `Projectile::target`), so it proves identity survives the round trip too.
fn entity_dump(game: &Game) -> Vec<(u64, String)> {
    let ecs = game.ecs();
    let mut dump = Vec::new();
    for id in ecs.entity_ids_ordered() {
        let mut row = String::new();
        ecs.query_one_with::<&Position, _>(id, |value| row.push_str(&format!("pos={value:?};")));
        ecs.query_one_with::<&Velocity, _>(id, |value| row.push_str(&format!("vel={value:?};")));
        ecs.query_one_with::<&Health, _>(id, |value| row.push_str(&format!("hp={value:?};")));
        ecs.query_one_with::<&Team, _>(id, |value| row.push_str(&format!("team={value:?};")));
        ecs.query_one_with::<&UnitKind, _>(id, |value| row.push_str(&format!("kind={value:?};")));
        ecs.query_one_with::<&Selected, _>(id, |value| row.push_str(&format!("sel={value:?};")));
        ecs.query_one_with::<&Order, _>(id, |value| row.push_str(&format!("order={value:?};")));
        ecs.query_one_with::<&AttackCooldown, _>(id, |value| {
            row.push_str(&format!("cd={value:?};"))
        });
        ecs.query_one_with::<&Building, _>(id, |value| row.push_str(&format!("bld={value:?};")));
        ecs.query_one_with::<&Projectile, _>(id, |value| row.push_str(&format!("proj={value:?};")));
        dump.push((id.to_bits().get(), row));
    }
    dump
}

/// Saves `game`, restores into a differently-seeded game and asserts the world
/// is reproduced exactly (state, tick, RNG, entity ids and components).
fn assert_round_trip(game: &Game) {
    let save = SaveFile::from_snapshot(game.sim().seed, game.sim().tick, game);
    let mut loaded = Game::new(game.sim().seed ^ 0xFFFF);
    save.restore_into(&mut loaded).expect("valid snapshot");

    assert_eq!(
        loaded.sim().tick,
        game.sim().tick,
        "tick must be restored, not re-simulated"
    );
    assert_eq!(loaded.sim().seed, game.sim().seed);
    assert_eq!(loaded.sim().rng_state(), game.sim().rng_state());
    assert_eq!(loaded.checksum(), game.checksum());
    assert_eq!(
        loaded.ecs().entity_ids_ordered(),
        game.ecs().entity_ids_ordered(),
        "entity handles (index and generation) must be preserved"
    );
    assert_eq!(entity_dump(&loaded), entity_dump(game));
    assert_eq!(loaded.command_log(), game.command_log());
    assert_eq!(
        loaded.pending_commands().collect::<Vec<_>>(),
        game.pending_commands().collect::<Vec<_>>()
    );
}

#[test]
fn snapshot_at_tick_zero_restores_exactly() {
    let game = Game::new(0xABC);
    assert_eq!(game.sim().tick, 0);
    assert_round_trip(&game);
}

#[test]
fn snapshot_at_later_tick_restores_exactly() {
    let mut game = Game::new(0x1234);
    game.push_command(PlayerCommand::Select {
        x0: 80,
        y0: 110,
        x1: 120,
        y1: 146,
    });
    game.tick();
    game.push_command(PlayerCommand::Move { x: 128, y: 128 });
    for _ in 0..160 {
        game.tick();
    }
    // Leave a command queued but not applied.
    game.push_command(PlayerCommand::Queue {
        kind: UnitKind::Tank,
    });
    assert!(game.sim().tick > 0);
    assert_round_trip(&game);
}

#[test]
fn snapshot_restores_combat_state_and_embedded_targets() {
    // Long enough for projectiles, attack orders and casualties to exist.
    let mut game = Game::new(7);
    for _ in 0..400 {
        game.tick();
    }
    let attacks = game
        .ecs()
        .query::<&Order>()
        .iter()
        .filter(|order| matches!(**order, Order::Attack { .. }))
        .count();
    assert!(
        attacks > 0,
        "no attack orders to exercise identity remapping"
    );
    assert_round_trip(&game);
}

#[test]
fn replay_based_save_is_rejected_without_mutating() {
    let game = Game::new(5);
    // The old format was seed, tick, command log and pending commands, with no
    // sectioned container header.
    let mut old_payload = Vec::new();
    old_payload.extend_from_slice(&game.sim().seed.to_le_bytes());
    old_payload.extend_from_slice(&game.sim().tick.to_le_bytes());
    old_payload.extend_from_slice(&0u32.to_le_bytes());
    old_payload.extend_from_slice(&0u32.to_le_bytes());
    let save = SaveFile::new(game.sim().seed, game.sim().tick, old_payload);

    let mut loaded = Game::new(1);
    let before = loaded.checksum();
    let error = save
        .restore_into(&mut loaded)
        .expect_err("old replay save must be rejected");
    assert!(matches!(error, PersistenceError::BadMagic { .. }));
    assert_eq!(
        loaded.checksum(),
        before,
        "a failed restore must not mutate"
    );
}

#[test]
fn replay_of_recorded_session_reproduces_final_checksum() {
    let seed = 0x5151;
    let script = [
        (
            1u64,
            PlayerCommand::Select {
                x0: 80,
                y0: 110,
                x1: 120,
                y1: 146,
            },
        ),
        (2, PlayerCommand::Move { x: 128, y: 128 }),
        (
            10,
            PlayerCommand::Queue {
                kind: UnitKind::Infantry,
            },
        ),
        (
            120,
            PlayerCommand::Select {
                x0: 80,
                y0: 110,
                x1: 120,
                y1: 146,
            },
        ),
        (121, PlayerCommand::Move { x: 100, y: 100 }),
    ];

    let mut recorder = ReplayRecorder::new(seed);
    let mut game = Game::new(seed);
    let mut next = 0;
    for tick in 1..=180u64 {
        while next < script.len() && script[next].0 == tick {
            let command = script[next].1;
            recorder.record_command(tick, command.to_bytes());
            game.push_command(command);
            next += 1;
        }
        game.tick();
    }
    let expected = game.checksum();
    recorder.record_checksum(180, expected);

    let mut player = ReplayPlayer::new(recorder.finish());
    let mut replayed = Game::new(seed);
    for _ in 1..=180u64 {
        let tick = replayed.sim().tick + 1;
        for bytes in player.commands_for_tick(tick) {
            replayed.push_command(PlayerCommand::from_bytes(&bytes).expect("valid command"));
        }
        replayed.tick();
    }
    assert_eq!(replayed.checksum(), expected);
    assert_eq!(player.verify_checksum(180, replayed.checksum()), Some(true));
}
