use super::super::*;
use notmacro_engine::prelude::{Position, Velocity};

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
        .world
        .explored
        .iter()
        .position(|v| *v)
        .expect("some tile is explored");
    let unexplored = game
        .world
        .explored
        .iter()
        .position(|v| !*v)
        .expect("some tile is unexplored");
    let explored_count = game.world.explored.iter().filter(|v| **v).count();
    game.world.explored[explored] = false;
    game.world.explored[unexplored] = true;
    assert_eq!(
        game.world.explored.iter().filter(|v| **v).count(),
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
fn checksum_covers_buffered_commands_and_their_schedule() {
    let mut a = Game::new(0x7777);
    let mut b = Game::new(0x7777);
    assert_eq!(a.checksum(), b.checksum(), "equal states must match");

    // The pending command payload is state, even before it is applied.
    a.push_command(PlayerCommand::Queue {
        kind: UnitKind::Infantry,
    });
    assert_ne!(
        a.checksum(),
        b.checksum(),
        "buffered command must be hashed"
    );

    // Same command, different payload.
    b.push_command(PlayerCommand::Queue {
        kind: UnitKind::Tank,
    });
    assert_ne!(a.checksum(), b.checksum(), "command bytes must be hashed");

    // Same command bytes, different scheduled tick.
    let mut c = Game::new(0x7777);
    let mut d = Game::new(0x7777);
    c.set_command_delay(0);
    d.set_command_delay(5);
    c.push_local_command(PlayerCommand::Stop);
    d.push_local_command(PlayerCommand::Stop);
    assert_ne!(
        c.checksum(),
        d.checksum(),
        "scheduled tick must be part of the inbox state"
    );

    // Same tick and command, different submission sequence. The next counter
    // is equalized so only the scheduled entry's sequence differs.
    let mut e = Game::new(0x7777);
    let mut f = Game::new(0x7777);
    e.input
        .inbox
        .schedule_with_sequence(10, 5, PlayerCommand::Stop);
    f.input
        .inbox
        .schedule_with_sequence(10, 6, PlayerCommand::Stop);
    e.input.inbox.set_next_sequence(100);
    f.input.inbox.set_next_sequence(100);
    assert_ne!(e.checksum(), f.checksum(), "sequence must be hashed");
}

#[test]
fn checksum_hashes_stable_identity_and_references() {
    let mut game = Game::new(0x8888);
    let unit = game
        .ecs()
        .entity_ids_ordered()
        .into_iter()
        .find(|entity| game.ecs().get::<Order>(*entity).is_ok())
        .expect("a unit with an order");
    let target_entity = game
        .ecs()
        .entity_ids_ordered()
        .into_iter()
        .next()
        .expect("at least one entity");
    let target = *game.ecs().get::<StableId>(target_entity).unwrap();

    *game.ecs_mut().get_mut::<CombatTarget>(unit).unwrap() = CombatTarget(Some(target));
    let first = game.checksum();

    // A different stable target changes the hash.
    *game.ecs_mut().get_mut::<CombatTarget>(unit).unwrap() =
        CombatTarget(Some(StableId::new(target.get() + 1)));
    assert_ne!(
        game.checksum(),
        first,
        "CombatTarget must hash its stable target"
    );

    // The order itself is hashed too, including the new intents.
    let mut orders = Vec::new();
    for order in [
        Order::Idle,
        Order::MoveTo { x: 3, y: -4 },
        Order::AttackMoveTo { x: 3, y: -4 },
        Order::Hold,
    ] {
        *game.ecs_mut().get_mut::<Order>(unit).unwrap() = order;
        orders.push(game.checksum());
    }
    let mut distinct = orders.clone();
    distinct.sort_unstable();
    distinct.dedup();
    assert_eq!(
        distinct.len(),
        4,
        "every order intent must hash differently"
    );

    // Projectile targets are references too.
    let projectile = game.ecs_mut().spawn((
        Position::new(1, 2),
        Velocity { dx: 1, dy: 2 },
        Projectile {
            damage: 3,
            team: Team(0),
            ttl: 4,
            target,
            fx: 16,
            fy: 32,
        },
        StableId::new(1_000_000),
    ));
    let first = game.checksum();
    *game.ecs_mut().get_mut::<Projectile>(projectile).unwrap() = Projectile {
        damage: 3,
        team: Team(0),
        ttl: 4,
        target: StableId::new(target.get() + 1),
        fx: 16,
        fy: 32,
    };
    assert_ne!(
        game.checksum(),
        first,
        "Projectile::target must hash its stable target"
    );

    // The stored velocity moves the projectile when homing has no target, so
    // it is authoritative state too.
    let first = game.checksum();
    *game.ecs_mut().get_mut::<Velocity>(projectile).unwrap() = Velocity { dx: -1, dy: 5 };
    assert_ne!(game.checksum(), first, "Projectile velocity must hash");

    // Changing an entity's own StableId is observable state.
    let before = game.checksum();
    *game.ecs_mut().get_mut::<StableId>(unit).unwrap() = StableId::new(999_999);
    assert_ne!(
        game.checksum(),
        before,
        "a StableId change must change the checksum"
    );
}

#[test]
fn travel_order_coordinates_change_the_checksum() {
    let mut game = Game::empty(1);
    let entity = game.spawn_unit_at(PLAYER_TEAM, UnitKind::Infantry, Position::new(10, 10));
    // Each consecutive order differs only in one coordinate (or the tag), so a
    // regression that hashed `(tag, 0, 0)` would repeat a hash.
    let orders = [
        Order::MoveTo { x: 10, y: 20 },
        Order::MoveTo { x: 11, y: 20 },
        Order::MoveTo { x: 11, y: 21 },
        Order::AttackMoveTo { x: 11, y: 21 },
        Order::AttackMoveTo { x: 12, y: 21 },
        Order::AttackMoveTo { x: 12, y: 22 },
    ];
    let mut hashes = Vec::new();
    for order in orders {
        *game.ecs_mut().get_mut::<Order>(entity).expect("order") = order;
        hashes.push((order, game.checksum()));
    }
    for pair in hashes.windows(2) {
        assert_ne!(
            pair[0].1, pair[1].1,
            "{:?} and {:?} must hash differently",
            pair[0].0, pair[1].0
        );
    }
}

#[test]
fn checksum_is_identical_for_every_worker_count() {
    // T2: `par_map_deterministic` stores rows by input index, so a
    // scheduler with any number of workers must produce the same hash.
    let mut game = Game::new(5);
    for _ in 0..30 {
        game.tick();
    }
    let reference = game.checksum_with_workers(1);
    for workers in 1..=8 {
        assert_eq!(
            game.checksum_with_workers(workers),
            reference,
            "checksum diverged with {workers} workers"
        );
    }
}
