//! Restore-path hardening tests: impossible state and malformed containers.

use notmacro_engine::persistence::SECTIONED_MAGIC;
use notmacro_engine::prelude::{
    crc32, ByteWriter, EntityHandle as Entity, PersistenceError, Position, Section, SectionedSave,
    Snapshot, SECTIONED_VERSION,
};

use super::sections::{
    KEY_AI, KEY_COMMANDS, KEY_ENTITIES, KEY_FOG, KEY_FORMAT, KEY_OUTCOME, KEY_QUEUES,
    KEY_RESOURCES, KEY_SIM, KEY_TILES,
};
use crate::world::{
    CombatTarget, Game, Order, PlayerCommand, Projectile, StableId, UnitKind, MAP_W, PLAYER_TEAM,
    TEAM_COUNT,
};

fn snapshot_of(game: &Game) -> Vec<u8> {
    let mut bytes = Vec::new();
    game.snapshot(&mut bytes);
    bytes
}

fn restore(bytes: &[u8]) -> Result<(), PersistenceError> {
    Game::empty(7).restore(bytes)
}

fn valid_snapshot() -> Vec<u8> {
    let mut game = Game::new(7);
    for _ in 0..40 {
        game.tick();
    }
    game.push_local_command(PlayerCommand::Stop);
    snapshot_of(&game)
}

fn first_unit(game: &Game) -> Entity {
    game.ecs()
        .entity_ids_ordered()
        .into_iter()
        .find(|entity| {
            game.ecs().get::<UnitKind>(*entity).is_ok()
                && game.ecs().get::<Position>(*entity).is_ok()
        })
        .expect("a live unit")
}

/// Rebuilds a container from `save`'s header and `sections`, with a valid
/// trailing checksum so mutations reach the payload decoders.
fn encode(save: &SectionedSave, sections: &[Section]) -> Vec<u8> {
    let mut out = Vec::new();
    {
        let mut writer = ByteWriter::new(&mut out);
        writer.magic(SECTIONED_MAGIC);
        writer.u16(SECTIONED_VERSION);
        writer.u64(save.seed);
        writer.u64(save.tick);
        writer.u32(save.schema().id);
        writer.u16(save.schema().version);
        writer.u32(sections.len() as u32);
        for section in sections {
            writer.u32(section.key);
            writer.bytes(&section.payload).expect("payload fits");
        }
    }
    let checksum = crc32(&out);
    out.extend_from_slice(&checksum.to_le_bytes());
    out
}

/// Rewrites the trailing checksum after an in-place mutation of the body.
fn reseal(bytes: &mut [u8]) {
    let split = bytes.len() - 4;
    let checksum = crc32(&bytes[..split]);
    bytes[split..].copy_from_slice(&checksum.to_le_bytes());
}

fn corrupt(save: &SectionedSave, key: u32, mutate: impl FnOnce(&mut Vec<u8>)) -> Vec<u8> {
    let mut sections: Vec<Section> = save.iter().cloned().collect();
    let section = sections
        .iter_mut()
        .find(|section| section.key == key)
        .expect("section exists");
    mutate(&mut section.payload);
    encode(save, &sections)
}

#[test]
fn malformed_containers_are_rejected_without_panicking() {
    let full = valid_snapshot();
    assert!(restore(&full).is_ok(), "the baseline snapshot must restore");

    // Truncation at several lengths, including inside the header and the tail.
    for len in [0, 1, 3, 4, 5, 8, 16, 27, full.len() / 2, full.len() - 1] {
        assert!(restore(&full[..len]).is_err(), "truncated to {len} bytes");
    }

    // Wrong container magic.
    let mut wrong_magic = full.clone();
    wrong_magic[0] ^= 0xFF;
    assert!(restore(&wrong_magic).is_err(), "wrong magic");

    // Huge declared section count, resealed so only the count is wrong.
    let mut huge_count = full.clone();
    huge_count[28..32].copy_from_slice(&u32::MAX.to_le_bytes());
    reseal(&mut huge_count);
    assert!(restore(&huge_count).is_err(), "huge section count");

    let save = SectionedSave::from_bytes(&full).expect("valid container");

    // Duplicate section key.
    let mut sections: Vec<Section> = save.iter().cloned().collect();
    let first = sections[0].clone();
    sections.push(first);
    assert!(
        restore(&encode(&save, &sections)).is_err(),
        "duplicate section"
    );

    // One byte removed from each section payload: every decoder must report an
    // error instead of panicking or accepting a short payload.
    for section in save.iter() {
        let mut sections: Vec<Section> = save.iter().cloned().collect();
        sections
            .iter_mut()
            .find(|candidate| candidate.key == section.key)
            .expect("section exists")
            .payload
            .pop();
        assert!(
            restore(&encode(&save, &sections)).is_err(),
            "section {:#04x} truncated",
            section.key
        );
    }
}

#[test]
fn corrupted_section_payloads_are_rejected_without_panicking() {
    let save = SectionedSave::from_bytes(&valid_snapshot()).expect("valid container");
    let cases: [(&str, Vec<u8>); 11] = [
        ("format magic", corrupt(&save, KEY_FORMAT, |p| p[0] ^= 0xFF)),
        (
            "sim accumulator",
            corrupt(&save, KEY_SIM, |p| {
                let tail = p.len() - 8;
                p[tail..].copy_from_slice(&u64::MAX.to_le_bytes());
            }),
        ),
        ("tiles length", corrupt(&save, KEY_TILES, |p| p[0] ^= 0xFF)),
        (
            "entities count",
            corrupt(&save, KEY_ENTITIES, |p| {
                p[8..12].copy_from_slice(&u32::MAX.to_le_bytes());
            }),
        ),
        (
            "resources team count",
            corrupt(&save, KEY_RESOURCES, |p| p[0] ^= 0xFF),
        ),
        (
            "queues team count",
            corrupt(&save, KEY_QUEUES, |p| p[0] ^= 0xFF),
        ),
        ("outcome tag", corrupt(&save, KEY_OUTCOME, |p| p[0] = 0xFF)),
        (
            "ai team",
            corrupt(&save, KEY_AI, |p| p[0] = TEAM_COUNT as u8),
        ),
        (
            "ai team is the player's",
            corrupt(&save, KEY_AI, |p| p[0] = PLAYER_TEAM),
        ),
        ("fog length", corrupt(&save, KEY_FOG, |p| p[0] ^= 0xFF)),
        (
            "command log count",
            corrupt(&save, KEY_COMMANDS, |p| {
                p[0..4].copy_from_slice(&u32::MAX.to_le_bytes());
            }),
        ),
    ];

    for (label, bytes) in cases {
        assert!(restore(&bytes).is_err(), "{label} must be rejected");
    }
}

#[test]
fn the_previous_format_version_is_still_read() {
    let save = SectionedSave::from_bytes(&valid_snapshot()).expect("valid container");
    let bytes = corrupt(&save, KEY_FORMAT, |payload| {
        let version = super::LEGACY_FORMAT_VERSION.to_le_bytes();
        let len = payload.len();
        payload[len - 2..].copy_from_slice(&version);
    });
    assert!(
        restore(&bytes).is_ok(),
        "the legacy version must stay readable"
    );
}

#[test]
fn impossible_world_state_is_rejected_on_restore() {
    // A position off the tilemap would index map-sized arrays out of bounds.
    for (x, y) in [(-1, 0), (MAP_W, 0)] {
        let mut game = Game::new(7);
        let entity = first_unit(&game);
        *game
            .ecs_mut()
            .get_mut::<Position>(entity)
            .expect("position") = Position::new(x, y);
        assert!(
            matches!(
                restore(&snapshot_of(&game)),
                Err(PersistenceError::InvalidState { .. })
            ),
            "position ({x}, {y}) must be rejected"
        );
    }

    // A move target off the tilemap would index the flow field out of bounds.
    let mut game = Game::new(7);
    let entity = first_unit(&game);
    *game.ecs_mut().get_mut::<Order>(entity).expect("order") = Order::MoveTo { x: MAP_W, y: 0 };
    assert!(matches!(
        restore(&snapshot_of(&game)),
        Err(PersistenceError::InvalidState { .. })
    ));

    // A reference to an id that was never allocated.
    let mut game = Game::new(7);
    let entity = first_unit(&game);
    *game
        .ecs_mut()
        .get_mut::<CombatTarget>(entity)
        .expect("combat target") = CombatTarget(Some(StableId::new(u64::MAX)));
    assert!(matches!(
        restore(&snapshot_of(&game)),
        Err(PersistenceError::InvalidState { .. })
    ));

    // A counter that cannot be incremented again.
    let mut game = Game::new(7);
    game.identity.next_id = u64::MAX;
    assert!(matches!(
        restore(&snapshot_of(&game)),
        Err(PersistenceError::InvalidState { .. })
    ));

    // A negative stockpile.
    let mut game = Game::new(7);
    game.economy.resources[0].set(-1);
    assert!(matches!(
        restore(&snapshot_of(&game)),
        Err(PersistenceError::InvalidState { .. })
    ));

    // A projectile coordinate outside the reachable fixed-point range.
    let mut game = Game::new(7);
    let projectile = (0..400)
        .find_map(|_| {
            game.tick();
            game.ecs()
                .entity_ids_ordered()
                .into_iter()
                .find(|entity| game.ecs().get::<Projectile>(*entity).is_ok())
        })
        .expect("a projectile exists after enough combat");
    game.ecs_mut()
        .get_mut::<Projectile>(projectile)
        .expect("projectile")
        .fx = i32::MAX;
    assert!(matches!(
        restore(&snapshot_of(&game)),
        Err(PersistenceError::InvalidState { .. })
    ));
}
