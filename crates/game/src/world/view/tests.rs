//! Tests for the render-facing view lists and their visibility filter.

use super::*;

fn collect_sprites(game: &Game) -> Vec<SpriteView> {
    let mut out = Vec::new();
    game.for_each_sprite(|sprite| out.push(sprite));
    out
}

fn collect_visible_sprites(game: &Game) -> Vec<SpriteView> {
    let mut out = Vec::new();
    game.for_each_visible_sprite_interpolated(1.0, |sprite| out.push(sprite));
    out
}

#[test]
fn unseen_enemies_never_enter_the_visible_lists() {
    let game = Game::new(21);
    let visible = collect_visible_sprites(&game);
    assert!(!visible.is_empty());
    assert!(
        visible.iter().all(|sprite| sprite.team == PLAYER_TEAM
            || game.is_visible(sprite.x as i32, sprite.y as i32)),
        "an entity outside player vision must be filtered"
    );
    // The unfiltered list does contain hidden enemies, so the filter is
    // actually doing something rather than passing an empty scene.
    assert!(collect_sprites(&game).iter().any(|sprite| {
        sprite.team != PLAYER_TEAM && !game.is_visible(sprite.x as i32, sprite.y as i32)
    }));

    // Two worlds differing only by an unseen enemy's position must produce
    // identical visible output.
    let mut other = Game::new(21);
    let hidden_enemy = other
        .ecs
        .query::<(Entity, &Team, &Position, &UnitKind)>()
        .iter()
        .find(|(_, team, pos, _)| team.0 != PLAYER_TEAM && !other.is_visible(pos.x, pos.y))
        .map(|(entity, _, _, _)| entity)
        .expect("the AI army has units outside player vision");
    assert!(!other.is_visible(1, 1), "the destination is hidden");
    *other
        .ecs_mut()
        .get_mut::<Position>(hidden_enemy)
        .expect("enemy position") = Position::new(1, 1);
    assert_eq!(
        visible,
        collect_visible_sprites(&other),
        "moving an unseen enemy cannot change what the viewer sees"
    );
}

fn collect_buildings(game: &Game) -> Vec<BuildingView> {
    let mut out = Vec::new();
    game.for_each_visible_building_interpolated(1.0, |building| out.push(building));
    out
}

#[test]
fn hidden_structures_keep_their_last_known_state() {
    use notmacro_engine::prelude::Health;

    let mut game = Game::new(21);
    // An enemy structure and a player unit that can go and observe it.
    let (building, building_pos) = game
        .ecs
        .query::<(Entity, &Team, &Position, &Building)>()
        .iter()
        .find(|(_, team, _, _)| team.0 != PLAYER_TEAM)
        .map(|(entity, _, pos, _)| (entity, *pos))
        .expect("the AI has a base");
    let scout = game
        .ecs
        .query::<(Entity, &Team, &UnitKind)>()
        .iter()
        .find(|(_, team, _)| team.0 == PLAYER_TEAM)
        .map(|(entity, _, _)| entity)
        .expect("the player has units");
    let id = game
        .ecs()
        .get::<StableId>(building)
        .expect("stable id")
        .get();

    // Nothing at the AI base is known before the scout arrives.
    assert!(!collect_buildings(&game).iter().any(|b| b.id == id));

    // Observe it: the structure enters the remembered snapshot.
    *game
        .ecs_mut()
        .get_mut::<Position>(scout)
        .expect("scout position") = Position::new(building_pos.x + 1, building_pos.y);
    game.tick();
    let known = collect_buildings(&game);
    let observed = known.iter().find(|b| b.id == id).expect("observed base");
    assert_eq!(observed.health, 1.0);

    // Damage it while it is hidden and walk the scout away.
    let max = game.ecs().get::<Health>(building).expect("health").max;
    *game.ecs_mut().get_mut::<Health>(building).expect("health") = Health { current: 1, max };
    *game
        .ecs_mut()
        .get_mut::<Position>(scout)
        .expect("scout position") = Position::new(1, 1);
    game.tick();
    let ghost = collect_buildings(&game);
    let ghost = ghost.iter().find(|b| b.id == id).expect("remembered base");
    assert_eq!(
        ghost.health, 1.0,
        "damage taken out of sight must not leak through the fog"
    );

    // Destroying it out of sight keeps the last-known ghost on explored ground.
    let _ = game.ecs_mut().despawn(building);
    game.tick();
    assert!(collect_buildings(&game).iter().any(|b| b.id == id));
}

#[test]
fn contact_filter_is_shared_by_units_and_structures() {
    let game = Game::new(21);
    assert!(contact_known(&game, 0, 0, PLAYER_TEAM));
    assert!(
        !contact_known(&game, 200, 200, PLAYER_TEAM + 1),
        "an unseen enemy is not a contact"
    );
    assert!(!structure_known(&game, 200, 200, PLAYER_TEAM + 1));
}

#[test]
fn view_lists_are_cached_per_tick() {
    let mut game = Game::new(5);
    collect_sprites(&game);
    assert_eq!(game.view_cache.borrow().rebuilds(), 1);
    collect_sprites(&game);
    assert_eq!(
        game.view_cache.borrow().rebuilds(),
        1,
        "same tick must reuse the cached lists"
    );
    game.tick();
    collect_sprites(&game);
    assert_eq!(game.view_cache.borrow().rebuilds(), 2);
}

#[test]
fn previous_views_are_kept_only_for_a_single_tick() {
    let mut game = Game::new(3);
    game.tick();
    let _ = collect_sprites(&game);
    assert!(
        game.view_cache.borrow().sprites.previous.is_empty(),
        "the first build has no history"
    );
    game.tick();
    let _ = collect_sprites(&game);
    assert!(
        !game.view_cache.borrow().sprites.previous.is_empty(),
        "one elapsed tick leaves one tick of history"
    );
    game.tick();
    game.tick();
    let _ = collect_sprites(&game);
    assert!(
        game.view_cache.borrow().sprites.previous.is_empty(),
        "a multi-tick gap cannot be interpolated"
    );
}

#[test]
fn interpolation_is_presentation_only() {
    let mut game = Game::new(9);
    for _ in 0..30 {
        game.tick();
    }
    // Build the cache at tick 30 so the next tick has history to lerp.
    let _ = collect_sprites(&game);
    game.tick();

    let checksum = game.checksum();
    let tick = game.sim().tick;
    let rng = game.sim().rng_state_fingerprint();
    let plain = collect_sprites(&game);

    let mut seen = 0;
    for alpha in [0.0, 0.25, 0.5, 0.75, 1.0] {
        game.for_each_sprite_interpolated(alpha, |_| seen += 1);
        game.for_each_building_interpolated(alpha, |_| {});
        game.for_each_projectile_interpolated(alpha, |_| {});
    }
    assert!(seen > 0, "the scene has sprites to interpolate");
    assert_eq!(
        game.checksum(),
        checksum,
        "interpolation changed the state checksum"
    );
    assert_eq!(game.sim().tick, tick);
    assert_eq!(game.sim().rng_state_fingerprint(), rng);
    // Reads never write back into the cached views.
    assert_eq!(collect_sprites(&game), plain);
}

#[test]
fn cached_views_match_a_direct_sorted_query() {
    let mut game = Game::new(11);
    for _ in 0..40 {
        game.tick();
    }

    let mut expected_sprites: Vec<(u64, SpriteView)> = game
        .ecs
        .query::<(
            Entity,
            &StableId,
            &Position,
            &Team,
            &UnitKind,
            &Health,
            &Selected,
        )>()
        .iter()
        .map(|(entity, stable, pos, team, kind, health, selected)| {
            (
                entity.to_bits().get(),
                SpriteView {
                    x: pos.x as f32,
                    y: pos.y as f32,
                    kind: *kind,
                    team: team.0,
                    health: health_fraction(health),
                    selected: selected.0,
                    id: stable.get(),
                },
            )
        })
        .collect();
    expected_sprites.sort_by_key(|(key, _)| *key);
    assert_eq!(
        collect_sprites(&game),
        expected_sprites
            .into_iter()
            .map(|(_, s)| s)
            .collect::<Vec<_>>()
    );

    // Structures are keyed and ordered by stable id; nothing has been observed
    // beyond the player's own base in this no-input game.
    let mut expected_buildings: Vec<(u64, BuildingView)> = game
        .ecs
        .query::<(Entity, &StableId, &Position, &Team, &Building, &Health)>()
        .iter()
        .filter(|(_, _, pos, team, _, _)| team.0 == PLAYER_TEAM || game.is_explored(pos.x, pos.y))
        .map(|(_, stable, pos, team, building, health)| {
            (
                stable.get(),
                BuildingView {
                    x: pos.x as f32,
                    y: pos.y as f32,
                    kind: building.kind(),
                    team: team.0,
                    health: health_fraction(health),
                    id: stable.get(),
                },
            )
        })
        .collect();
    expected_buildings.sort_by_key(|(key, _)| *key);
    let mut buildings = Vec::new();
    game.for_each_building(|building| buildings.push(building));
    assert_eq!(
        buildings,
        expected_buildings
            .into_iter()
            .map(|(_, b)| b)
            .collect::<Vec<_>>()
    );
}
