//! Restore rejects worlds with impossible placement.

use notmacro_engine::prelude::{EntityHandle as Entity, PersistenceError, Position, Snapshot};

use crate::world::{Building, Game, UnitKind};

#[test]
fn overlapping_occupancy_is_rejected_on_restore() {
    // Two units on one tile: the current format cannot describe that world.
    let mut game = Game::new(7);
    let units: Vec<Entity> = game
        .ecs()
        .query::<(Entity, &UnitKind)>()
        .iter()
        .map(|(entity, _)| entity)
        .collect();
    let (first, second) = (units[0], units[1]);
    let shared = *game.ecs().get::<Position>(second).expect("position");
    *game.ecs_mut().get_mut::<Position>(first).expect("position") = shared;
    let mut bytes = Vec::new();
    game.snapshot(&mut bytes);
    let mut empty = Game::empty(7);
    assert!(
        matches!(
            empty.restore(&bytes),
            Err(PersistenceError::InvalidState { reason }) if reason.contains("share a tile")
        ),
        "two units on one tile must be rejected with a clear reason"
    );

    // A unit standing inside a building is equally impossible.
    let mut game = Game::new(7);
    let unit = game
        .ecs()
        .query::<(Entity, &UnitKind)>()
        .iter()
        .map(|(entity, _)| entity)
        .next()
        .expect("a unit");
    let building = game
        .ecs()
        .query::<(&Position, &Building)>()
        .iter()
        .map(|(pos, _)| *pos)
        .next()
        .expect("a building");
    *game.ecs_mut().get_mut::<Position>(unit).expect("position") = building;
    let mut bytes = Vec::new();
    game.snapshot(&mut bytes);
    let mut empty = Game::empty(7);
    assert!(
        matches!(
            empty.restore(&bytes),
            Err(PersistenceError::InvalidState { reason }) if reason.contains("building")
        ),
        "a unit inside a building must be rejected with a clear reason"
    );
}

#[test]
fn a_version_5_save_with_an_overlap_is_rejected() {
    // Version 5 is the first strict version: the same overlapping world that
    // version 4 accepts and repairs must be rejected here. This pins the
    // placement-version split independently of the current format version.
    let mut game = Game::new(7);
    let units: Vec<Entity> = game
        .ecs()
        .query::<(Entity, &UnitKind)>()
        .iter()
        .map(|(entity, _)| entity)
        .collect();
    let (first, second) = (units[0], units[1]);
    let shared = *game.ecs().get::<Position>(second).expect("position");
    *game.ecs_mut().get_mut::<Position>(first).expect("position") = shared;

    let bytes = game
        .encode_snapshot_version(5)
        .expect("encode a version-5 save");
    let mut empty = Game::empty(7);
    assert!(
        matches!(
            empty.restore(&bytes),
            Err(PersistenceError::InvalidState { reason }) if reason.contains("share a tile")
        ),
        "a version-5 save with two units on one tile must be rejected"
    );
}

#[test]
fn legacy_overlaps_are_repaired_and_the_world_stays_saveable() {
    // The old spawn sampled tiles with replacement; a version-4 save with an
    // overlap must load, be repaired, and remain saveable afterwards.
    let mut game = Game::new(7);
    let units: Vec<Entity> = game
        .ecs()
        .query::<(Entity, &UnitKind)>()
        .iter()
        .map(|(entity, _)| entity)
        .collect();
    let (first, second) = (units[0], units[1]);
    let shared = *game.ecs().get::<Position>(second).expect("position");
    *game.ecs_mut().get_mut::<Position>(first).expect("position") = shared;

    // A genuine version-4 container (valid checksums, legacy validation):
    // version 5 is the first one that rejects overlaps.
    let bytes = game
        .encode_snapshot_version(4)
        .expect("encode a legacy save");

    let mut restored = Game::empty(7);
    restored
        .restore(&bytes)
        .expect("a legacy save with an overlap is accepted and repaired");

    // The repaired world is valid, so it can be saved and restored again.
    let mut resaved = Vec::new();
    restored.snapshot(&mut resaved);
    let mut again = Game::empty(7);
    again
        .restore(&resaved)
        .expect("a repaired legacy world is saveable");
}
