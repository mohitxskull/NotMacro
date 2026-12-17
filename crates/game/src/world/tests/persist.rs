use super::super::*;
use super::{random_command, xorshift64};
use notmacro_engine::prelude::{Health, Position, Velocity};
use notmacro_engine::prelude::{PersistenceError, SaveFile, Snapshot};

use crate::world::production::{build_ticks, MAX_QUEUE};

mod goals;
mod placement;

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

#[test]
fn from_snapshot_restores_into_an_empty_world() {
    let mut game = Game::new(0x1234);
    for _ in 0..30 {
        game.tick();
    }
    let save = SaveFile::from_snapshot(game.sim().seed, game.sim().tick, &game);

    // The empty world really is empty: no procedurally spawned army or
    // buildings, so loading cannot have run a full `Game::new` first.
    let empty = Game::empty(save.seed());
    assert_eq!(empty.ecs.query::<(&StableId,)>().iter().count(), 0);

    let loaded = Game::from_snapshot(save.seed(), save.payload()).expect("valid snapshot");
    assert_eq!(loaded.sim().tick, game.sim().tick);
    assert_eq!(loaded.checksum(), game.checksum());
}

/// Canonical dump of every live entity and every component it carries.
///
/// Keyed and ordered by [`StableId`], not by runtime handle, and includes the
/// stable references embedded in `CombatTarget` and `Projectile::target`, so
/// it proves persistent identity survives the round trip.
fn entity_dump(game: &Game) -> Vec<(u64, String)> {
    let ecs = game.ecs();
    let mut dump = Vec::new();
    for id in ecs.entity_ids_ordered() {
        let mut row = String::new();
        let mut stable = None;
        ecs.query_one_with::<&StableId, _>(id, |value| stable = Some(*value));
        let stable = stable.expect("every entity carries a StableId");
        row.push_str(&format!("sid={};", stable.get()));
        ecs.query_one_with::<&Position, _>(id, |value| row.push_str(&format!("pos={value:?};")));
        ecs.query_one_with::<&Velocity, _>(id, |value| row.push_str(&format!("vel={value:?};")));
        ecs.query_one_with::<&Health, _>(id, |value| row.push_str(&format!("hp={value:?};")));
        ecs.query_one_with::<&Team, _>(id, |value| row.push_str(&format!("team={value:?};")));
        ecs.query_one_with::<&UnitKind, _>(id, |value| row.push_str(&format!("kind={value:?};")));
        ecs.query_one_with::<&Selected, _>(id, |value| row.push_str(&format!("sel={value:?};")));
        ecs.query_one_with::<&Order, _>(id, |value| row.push_str(&format!("order={value:?};")));
        ecs.query_one_with::<&CombatTarget, _>(id, |value| {
            row.push_str(&format!("target={value:?};"))
        });
        ecs.query_one_with::<&AttackCooldown, _>(id, |value| {
            row.push_str(&format!("cd={value:?};"))
        });
        ecs.query_one_with::<&MoveGoal, _>(id, |value| row.push_str(&format!("goal={value:?};")));
        ecs.query_one_with::<&Building, _>(id, |value| row.push_str(&format!("bld={value:?};")));
        ecs.query_one_with::<&Projectile, _>(id, |value| row.push_str(&format!("proj={value:?};")));
        dump.push((stable.get(), row));
    }
    dump.sort_by_key(|(stable, _)| *stable);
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
    assert_eq!(
        loaded.sim().accumulator_nanos(),
        game.sim().accumulator_nanos(),
        "the clock accumulator is saved state"
    );
    assert_eq!(loaded.checksum(), game.checksum());
    // Runtime handles are deliberately *not* compared: restore spawns fresh
    // entities and hecs may assign different ids/generations. Stable identity
    // and every component (including embedded references) must match.
    assert_eq!(entity_dump(&loaded), entity_dump(game));
    for (stable, _) in entity_dump(&loaded) {
        let stable = StableId::new(stable);
        let entity = loaded
            .identity
            .index
            .get(stable)
            .expect("every live stable id is indexed");
        assert!(loaded.ecs().contains(entity));
    }
    assert_eq!(loaded.identity.next_id, game.identity.next_id);
    assert_eq!(loaded.command_log(), game.command_log());
    assert_eq!(loaded.command_delay(), game.command_delay());
    assert_eq!(
        loaded.input.inbox.next_sequence(),
        game.input.inbox.next_sequence()
    );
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
        .query::<&CombatTarget>()
        .iter()
        .filter(|target| target.0.is_some())
        .count();
    assert!(
        attacks > 0,
        "no combat targets to exercise identity remapping"
    );
    assert_round_trip(&game);
}

#[test]
fn restore_after_despawn_respawn_churn_matches_checksum_and_references() {
    let mut game = Game::new(7);
    for _ in 0..300 {
        game.tick();
    }

    // Force allocator churn: free a unit's handle, then spawn a replacement so
    // the original world keeps a recycled id with a bumped generation.
    let victim = game
        .ecs()
        .entity_ids_ordered()
        .into_iter()
        .find(|entity| {
            game.ecs().get::<UnitKind>(*entity).is_ok()
                && game.ecs().get::<Position>(*entity).is_ok()
        })
        .expect("a live unit");
    let position = *game.ecs().get::<Position>(victim).unwrap();
    let team = game.ecs().get::<Team>(victim).unwrap().0;
    let kind = *game.ecs().get::<UnitKind>(victim).unwrap();
    assert!(game.despawn_tracked(victim));
    game.spawn_unit_at(team, kind, position);

    let expected = game.checksum();
    let save = SaveFile::from_snapshot(game.sim().seed, game.sim().tick, &game);
    let mut loaded = Game::new(game.sim().seed ^ 0xFFFF);
    save.restore_into(&mut loaded).expect("valid snapshot");

    assert_eq!(loaded.checksum(), expected, "logical state must round-trip");
    assert_eq!(entity_dump(&loaded), entity_dump(&game));
    assert_ne!(
        loaded.ecs().entity_ids_ordered(),
        game.ecs().entity_ids_ordered(),
        "churn must leave runtime handles different after restore"
    );
    assert_eq!(loaded.identity.next_id, game.identity.next_id);
    assert_eq!(
        loaded.identity.index.len(),
        loaded.ecs().entity_ids_ordered().len()
    );

    // Every reference that resolved before still resolves to a live entity.
    for entity in loaded.ecs().entity_ids_ordered() {
        if let Ok(combat) = loaded.ecs().get::<CombatTarget>(entity) {
            if let Some(target) = combat.0 {
                if let Some(handle) = loaded.identity.index.get(target) {
                    assert!(loaded.ecs().contains(handle));
                }
            }
        }
        if let Ok(projectile) = loaded.ecs().get::<Projectile>(entity) {
            if let Some(handle) = loaded.identity.index.get(projectile.target) {
                assert!(loaded.ecs().contains(handle));
            }
        }
    }
}

#[test]
fn snapshot_and_save_round_trips_preserve_checksum_for_random_sessions() {
    let mut rng = 0x0DDB_A115_EED1_2345;
    for case in 0..6 {
        let seed = xorshift64(&mut rng);
        let mut game = Game::new(seed);
        let ticks = 1 + xorshift64(&mut rng) % 30;
        for _ in 0..ticks {
            if xorshift64(&mut rng).is_multiple_of(4) {
                let command = random_command(&mut rng);
                if xorshift64(&mut rng).is_multiple_of(2) {
                    game.push_command(command);
                } else {
                    game.push_local_command(command);
                }
            }
            game.tick();
        }
        // Leave a command queued (possibly for a future tick) half the time.
        if xorshift64(&mut rng).is_multiple_of(2) {
            game.push_local_command(random_command(&mut rng));
        }
        let expected = game.checksum();

        let mut bytes = Vec::new();
        game.snapshot(&mut bytes);
        let mut restored = Game::new(seed ^ 0xFFFF_FFFF);
        restored.restore(&bytes).expect("valid snapshot");
        assert_eq!(
            restored.checksum(),
            expected,
            "snapshot -> restore invariant, case {case}"
        );

        let save = SaveFile::from_snapshot(game.sim().seed, game.sim().tick, &game);
        let mut loaded = Game::new(seed ^ 0xAAAA_AAAA);
        save.restore_into(&mut loaded).expect("valid save");
        assert_eq!(
            loaded.checksum(),
            expected,
            "save -> load invariant, case {case}"
        );
    }
}

#[test]
fn queues_the_simulation_cannot_have_produced_are_rejected_on_restore() {
    // More orders than the per-team cap: the tail could never drain.
    let mut game = Game::new(7);
    for _ in 0..=MAX_QUEUE {
        game.economy.queues[0].push_back(ProductionOrder {
            kind: UnitKind::Infantry,
            remaining: 1,
        });
    }
    let mut bytes = Vec::new();
    game.snapshot(&mut bytes);
    assert!(
        matches!(
            Game::empty(7).restore(&bytes),
            Err(PersistenceError::InvalidState { .. })
        ),
        "an oversized queue must be rejected"
    );

    // An order that outlives its build time would stall forever.
    let mut game = Game::new(7);
    game.economy.queues[0].push_back(ProductionOrder {
        kind: UnitKind::Tank,
        remaining: build_ticks(UnitKind::Tank) + 1,
    });
    let mut bytes = Vec::new();
    game.snapshot(&mut bytes);
    assert!(
        matches!(
            Game::empty(7).restore(&bytes),
            Err(PersistenceError::InvalidState { .. })
        ),
        "an over-long order must be rejected"
    );

    // The boundary values (full queue, full build time) still restore.
    let mut game = Game::new(7);
    for kind in [UnitKind::Infantry, UnitKind::Tank] {
        game.economy.queues[0].push_back(ProductionOrder {
            kind,
            remaining: build_ticks(kind),
        });
    }
    let mut bytes = Vec::new();
    game.snapshot(&mut bytes);
    Game::empty(7)
        .restore(&bytes)
        .expect("boundary queue restores");
}

#[test]
fn a_container_header_that_disagrees_with_the_payload_is_rejected() {
    use notmacro_engine::prelude::PersistenceError;

    let mut game = Game::new(11);
    for _ in 0..3 {
        game.tick();
    }
    let save = SaveFile::from_snapshot(game.sim().seed, game.sim().tick, &game);
    let mut loaded = Game::new(11);

    for bad in [
        SaveFile::new(save.seed() + 1, save.tick(), save.payload().to_vec()),
        SaveFile::new(save.seed(), save.tick() + 1, save.payload().to_vec()),
    ] {
        assert!(
            matches!(
                bad.restore_into(&mut loaded),
                Err(PersistenceError::HeaderMismatch { .. })
            ),
            "a header that disagrees with the payload must be rejected"
        );
    }
    save.restore_into(&mut loaded)
        .expect("matching header restores");
}
