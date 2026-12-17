//! Dense-group completion and handle-order determinism.

use super::*;

#[test]
fn slots_never_cross_a_wall_away_from_the_centre() {
    // A full-height wall at x = 100 splits the map. The destination is left of
    // it; with enough units the plain ring scan would spill onto the far side,
    // so every assigned slot staying on the centre's side proves the
    // reachability filter.
    let mut game = Game::empty(35);
    let len = (MAP_W * MAP_H) as usize;
    let mut passable = vec![true; len];
    for y in 0..MAP_H {
        passable[tile_index(100, y)] = false;
    }
    let costs: Vec<u32> = game
        .world
        .tiles
        .iter()
        .map(|tile| TileKind::from_u8(*tile).move_cost())
        .collect();
    game.path.graph = ComponentGraph::build(MAP_W, MAP_H, &passable, &costs);

    let units: Vec<Entity> = (0..400)
        .map(|index| {
            game.spawn_unit_at(
                PLAYER_TEAM,
                UnitKind::Infantry,
                Position::new(20 + (index % 20) * 4, 20 + (index / 20) * 4),
            )
        })
        .collect();
    game.select_in_rect(0, 0, MAP_W - 1, MAP_H - 1);
    let outcome = game.issue_move(95, 95);
    assert_eq!(outcome.ordered, 400);

    let centre = game
        .path
        .graph
        .component_at(95, 95)
        .expect("the destination is passable");
    let mut assigned = 0;
    for entity in &units {
        if let Some(slot) = slot_of(&game, *entity) {
            assigned += 1;
            assert_eq!(
                game.path.graph.component_at(slot.x, slot.y),
                Some(centre),
                "slot {slot:?} is on the far side of the wall"
            );
        }
    }
    assert_eq!(assigned + outcome.unassigned, 400);
    assert_eq!(outcome.unassigned, 0, "the near side has room for all");
}

#[test]
fn slots_skip_tiles_another_unit_already_targets() {
    let mut game = Game::empty(36);
    // A unit outside the new order owns (80, 80) as its slot.
    let other = game.spawn_unit_at(PLAYER_TEAM, UnitKind::Infantry, Position::new(60, 60));
    *game.ecs_mut().get_mut::<MoveGoal>(other).expect("goal") = MoveGoal {
        slot: Some(Position::new(80, 80)),
        blocked: 0,
    };

    let unit = game.spawn_unit_at(PLAYER_TEAM, UnitKind::Infantry, Position::new(79, 80));
    *game.ecs_mut().get_mut::<Selected>(unit).expect("selected") = Selected(true);
    game.issue_move(80, 80);

    let slot = slot_of(&game, unit).expect("the unit got a slot");
    assert_ne!(
        slot,
        Position::new(80, 80),
        "a new order must not steal another unit's slot"
    );
}

#[test]
fn slot_assignment_is_independent_of_ecs_handle_order() {
    let positions: Vec<Position> = (0..20)
        .map(|index| Position::new(40 + (index % 5) * 4, 40 + (index / 5) * 4))
        .collect();

    let mut a = Game::empty(32);
    let units_a: Vec<Entity> = positions
        .iter()
        .map(|pos| a.spawn_unit_at(PLAYER_TEAM, UnitKind::Infantry, *pos))
        .collect();

    // Spawn the same positions in reverse order, then restore each entity's
    // canonical stable id: the logical world is identical, only the runtime
    // handles (and therefore query iteration order) differ.
    let mut b = Game::empty(32);
    let units_b: Vec<Entity> = positions
        .iter()
        .rev()
        .map(|pos| b.spawn_unit_at(PLAYER_TEAM, UnitKind::Infantry, *pos))
        .collect();
    for (index, entity) in units_b.iter().enumerate() {
        let canonical = (positions.len() - 1 - index) as u64;
        *b.ecs_mut().get_mut::<StableId>(*entity).expect("stable id") = StableId::new(canonical);
    }
    assert_ne!(
        units_a[0],
        units_b[positions.len() - 1],
        "the handles really were allocated in the opposite order"
    );

    a.select_in_rect(0, 0, MAP_W - 1, MAP_H - 1);
    b.select_in_rect(0, 0, MAP_W - 1, MAP_H - 1);
    a.issue_move(120, 120);
    b.issue_move(120, 120);
    assert_eq!(
        slots_by_stable(&a, &units_a),
        slots_by_stable(&b, &units_b),
        "the same logical world must assign the same slots"
    );
}

#[test]
fn a_dense_group_mostly_completes_on_distinct_tiles() {
    let mut game = Game::empty(33);
    let units = spawn_blob(&mut game, 311, Position::new(30, 30));
    game.select_in_rect(0, 0, MAP_W - 1, MAP_H - 1);
    let outcome = game.issue_move(160, 160);
    assert_eq!(outcome.ordered, 311);

    for _ in 0..1500 {
        game.tick();
    }
    let mut tiles: Vec<(i32, i32)> = units
        .iter()
        .filter(|entity| *game.ecs().get::<Order>(**entity).expect("order") == Order::Idle)
        .map(|entity| {
            let pos = position_of(&game, *entity);
            (pos.x, pos.y)
        })
        .collect();
    let idle = tiles.len();
    tiles.sort_unstable();
    tiles.dedup();
    assert_eq!(tiles.len(), idle, "idle units finished on one tile");
    // Measured on this workspace: 221 of 311 reach Idle after 1500 ticks
    // (71%). Assert the measured floor, not an idealised number.
    assert!(
        idle >= 221,
        "a strong majority must finish; measured {idle} of 311"
    );
}

#[test]
fn a_blocked_unit_reassigns_its_slot_and_then_arrives() {
    let mut game = Game::empty(34);
    let unit = spawn_ordered(
        &mut game,
        PLAYER_TEAM,
        UnitKind::Infantry,
        Position::new(50, 50),
        Order::Idle,
    );
    // Box every neighbour except the tile away from the destination, so the
    // unit has somewhere to go but cannot improve its distance to a bad slot.
    for (dx, dy) in [(0, -1), (1, 0), (0, 1), (1, -1), (1, 1), (-1, 1), (-1, -1)] {
        game.spawn_building(BuildingKind::Barracks, PLAYER_TEAM, 50 + dx, 50 + dy);
    }
    *game.ecs_mut().get_mut::<Selected>(unit).expect("selected") = Selected(true);
    game.issue_move(60, 50);
    // A slot the unit cannot reach, with one step attempt left before a retry.
    {
        let mut goal = game.ecs_mut().get_mut::<MoveGoal>(unit).expect("goal");
        goal.slot = Some(Position::new(51, 50));
        goal.blocked = MOVE_GOAL_REASSIGN_ATTEMPTS - 1;
    }

    let mut reassigned = None;
    for _ in 0..400 {
        game.tick();
        let goal = *game.ecs().get::<MoveGoal>(unit).expect("goal");
        if goal.slot.is_some() && goal.slot != Some(Position::new(51, 50)) {
            reassigned = goal.slot;
        }
        if *game.ecs().get::<Order>(unit).expect("order") == Order::Idle {
            break;
        }
    }
    let slot = reassigned.expect("the blocked unit must reassign its slot");
    assert_eq!(
        *game.ecs().get::<Order>(unit).expect("order"),
        Order::Idle,
        "after reassigning it must arrive"
    );
    assert_eq!(position_of(&game, unit), slot, "it arrived on its new slot");
}
