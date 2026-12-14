//! Visibility and explored grids with true line of sight.
//!
//! Visibility is maintained **incrementally** with a per-tile refcount instead
//! of clearing and stamping the whole map every tick:
//!
//! * [`Scratch::fog_eyes`](super::scratch::Scratch) remembers the stamped
//!   position of every player unit.
//! * Each tick the eye map is diffed against the ECS. Only units that moved,
//!   spawned or despawned have their old visible set removed and their new one
//!   added.
//! * [`Scratch::fog_counts`](super::scratch::Scratch) counts how many eyes see
//!   a tile, so overlapping eyes stay visible until the last one leaves.
//!   `visible[i]` is exactly `counts[i] > 0` at all times.
//! * `explored` is sticky: it is only ever set, never cleared.
//!
//! A tile is visible only when the straight line from the eye to it is not
//! blocked earlier by an occluder ([`Game::blocks_sight`]): opaque terrain
//! (forest canopies) or a building footprint. Sight is computed with recursive
//! shadowcasting (see [`cast_light`]) using exact integer slopes, so the result
//! is deterministic and does not depend on floating point.
//!
//! When the set of building occluders changes (a building is built or
//! destroyed) every eye's line of sight may have changed, so the incremental
//! state is discarded and [`Game::rebuild_fog`] recomputes it. That is also the
//! full-recompute fallback used at construction and after loading a save.

use notmacro_engine::ecs::EntityHandle as Entity;
use notmacro_engine::ecs::{Ecs, Position};

use super::buildings::Building;
use super::map::{in_bounds, tile_index, tile_occludes};
use super::scratch::Scratch;
use super::units::PLAYER_TEAM;
use super::{Game, Team, UnitKind};

const VISION: i32 = 12;

/// A rational slope `num / den` with `den > 0`.
///
/// Shadowcasting compares the slopes of the cast ray boundaries, so exact
/// integer cross-multiplication replaces floating point.
type Slope = (i64, i64);

/// A slope with a positive denominator.
fn slope(num: i64, den: i64) -> Slope {
    if den < 0 {
        (-num, -den)
    } else {
        (num, den)
    }
}

/// Orders two slopes exactly.
fn cmp_slope(a: Slope, b: Slope) -> std::cmp::Ordering {
    (a.0 * b.1).cmp(&(b.0 * a.1))
}

/// The eight octant transforms: `(xx, xy, yx, yy)`.
///
/// For a point `(dx, dy)` in the current octant the map offset is
/// `(dx * xx + dy * xy, dx * yx + dy * yy)`.
const OCTANTS: [(i32, i32, i32, i32); 8] = [
    (1, 0, 0, 1),
    (0, 1, 1, 0),
    (0, -1, 1, 0),
    (-1, 0, 0, 1),
    (-1, 0, 0, -1),
    (0, -1, -1, 0),
    (0, 1, -1, 0),
    (1, 0, 0, -1),
];

/// Collects every in-bounds tile within `radius` of `eye` that is visible,
/// as dense tile indices sorted ascending and deduplicated.
///
/// `opaque(x, y)` reports whether an in-bounds tile blocks sight. The eye's own
/// tile is always visible (a unit standing in a thicket still sees its tile).
/// Out-of-bounds space is treated as opaque, so shadows stop at the map edge.
fn collect_visible_tiles(
    eye: Position,
    radius: i32,
    opaque: &impl Fn(i32, i32) -> bool,
    out: &mut Vec<usize>,
) {
    out.clear();
    if in_bounds(eye.x, eye.y) {
        out.push(tile_index(eye.x, eye.y));
    }
    for (xx, xy, yx, yy) in OCTANTS {
        cast_light(
            eye,
            1,
            (1, 1),
            (0, 1),
            radius,
            (xx, xy, yx, yy),
            opaque,
            out,
        );
    }
    out.sort_unstable();
    out.dedup();
}

/// Recursive shadowcasting for one octant.
///
/// `row` is the current distance ring, `start`/`end` are the angular bounds
/// (as slopes) still in shadow, and `(xx, xy, yx, yy)` maps octant-local
/// coordinates to the map. Cells are visited in a fixed order; a run of opaque
/// cells narrows the interval and recurses for the rows behind it.
#[allow(clippy::too_many_arguments)]
fn cast_light(
    eye: Position,
    row: i32,
    start: Slope,
    end: Slope,
    radius: i32,
    octant: (i32, i32, i32, i32),
    opaque: &impl Fn(i32, i32) -> bool,
    out: &mut Vec<usize>,
) {
    use std::cmp::Ordering;

    let (xx, xy, yx, yy) = octant;
    if cmp_slope(start, end) != Ordering::Greater {
        return;
    }
    let mut start = start;
    let mut new_start = start;

    for j in row..=radius {
        let dy = -j;
        let mut dx = -j - 1;
        let mut blocked = false;
        while dx <= 0 {
            dx += 1;
            let x = eye.x + dx * xx + dy * xy;
            let y = eye.y + dx * yx + dy * yy;
            let left = slope(2 * dx as i64 - 1, 2 * dy as i64 + 1);
            let right = slope(2 * dx as i64 + 1, 2 * dy as i64 - 1);

            if cmp_slope(start, right) == Ordering::Less {
                continue;
            }
            if cmp_slope(end, left) == Ordering::Greater {
                break;
            }

            let in_map = in_bounds(x, y);
            let here_opaque = !in_map || opaque(x, y);
            if in_map && dx * dx + dy * dy <= radius * radius {
                out.push(tile_index(x, y));
            }

            if blocked {
                if here_opaque {
                    new_start = right;
                    continue;
                }
                blocked = false;
                start = new_start;
            }

            if here_opaque && j < radius {
                blocked = true;
                cast_light(eye, j + 1, start, left, radius, octant, opaque, out);
                new_start = right;
            }
        }
        if blocked {
            break;
        }
    }
}

/// Adds or removes one eye's visible set from the refcounted fog state.
///
/// On add, the tile becomes visible when the first eye sees it and is marked
/// explored. On remove, it becomes invisible only when the last eye leaves.
/// `counts`, `visible` and `explored` stay mutually consistent after every
/// call. `tiles` is the reused per-eye output buffer.
fn stamp_eye(
    eye: Position,
    add: bool,
    opaque: &impl Fn(i32, i32) -> bool,
    tiles: &mut Vec<usize>,
    counts: &mut [u32],
    visible: &mut [bool],
    explored: &mut [bool],
) {
    collect_visible_tiles(eye, VISION, opaque, tiles);
    for &index in tiles.iter() {
        if add {
            counts[index] += 1;
            if counts[index] == 1 {
                visible[index] = true;
            }
            explored[index] = true;
        } else {
            debug_assert!(counts[index] > 0, "fog refcount underflow");
            counts[index] -= 1;
            if counts[index] == 0 {
                visible[index] = false;
            }
        }
    }
}

/// Collects the current player-team vision sources, sorted by entity id.
fn collect_eyes(ecs: &Ecs, out: &mut Vec<(Entity, Position)>) {
    out.clear();
    out.extend(
        ecs.query::<(Entity, &Position, &Team, &UnitKind)>()
            .iter()
            .filter(|(_, _, team, _)| team.0 == PLAYER_TEAM)
            .map(|(entity, pos, _, _)| (entity, *pos)),
    );
    out.sort_by_key(|(entity, _)| entity.to_bits().get());
}

/// Collects the sorted, deduped tiles occupied by buildings.
fn collect_buildings(ecs: &Ecs, out: &mut Vec<(i32, i32)>) {
    out.clear();
    for (pos, _) in ecs.query::<(&Position, &Building)>().iter() {
        out.push((pos.x, pos.y));
    }
    out.sort_unstable();
    out.dedup();
}

/// The line-of-sight occluder predicate for one fog pass.
fn occluder<'a>(tiles: &'a [u8], buildings: &'a [(i32, i32)]) -> impl Fn(i32, i32) -> bool + 'a {
    move |x, y| {
        if !in_bounds(x, y) {
            return false;
        }
        tile_occludes(tiles[tile_index(x, y)]) || buildings.binary_search(&(x, y)).is_ok()
    }
}

impl Game {
    /// Whether a tile blocks line of sight.
    ///
    /// A tile blocks sight when it is opaque terrain (forest) or a building
    /// stands on it. Out-of-bounds coordinates never block: there is nothing
    /// behind the map edge to reveal.
    pub fn blocks_sight(&self, x: i32, y: i32) -> bool {
        if !in_bounds(x, y) {
            return false;
        }
        if tile_occludes(self.world.tiles[tile_index(x, y)]) {
            return true;
        }
        self.ecs
            .query::<(&Position, &Building)>()
            .iter()
            .any(|(pos, _)| pos.x == x && pos.y == y)
    }

    /// Whether a tile is currently revealed by player vision.
    pub fn is_visible(&self, x: i32, y: i32) -> bool {
        in_bounds(x, y) && self.world.visible[tile_index(x, y)]
    }

    /// Whether a tile has ever been revealed (persistent fog memory).
    pub fn is_explored(&self, x: i32, y: i32) -> bool {
        in_bounds(x, y) && self.world.explored[tile_index(x, y)]
    }

    /// Applies only the eye changes since the previous tick.
    ///
    /// Movement, production spawns and cleanup despawns are all captured by
    /// diffing the remembered eye map against the ECS, so every source of
    /// position change is handled by the same hook. Building occluders are
    /// diffed too: when they change, every eye's sight may have changed and the
    /// grid is rebuilt.
    pub(super) fn update_fog(&mut self) {
        collect_buildings(&self.ecs, &mut self.scratch.fog_buildings);
        if self.scratch.fog_buildings != self.scratch.fog_buildings_prev {
            self.rebuild_fog();
            return;
        }

        let Self {
            ecs,
            world,
            scratch,
            ..
        } = self;
        let Scratch {
            fog_eyes,
            fog_current,
            fog_stale,
            fog_counts,
            fog_buildings,
            fog_visible_tiles,
            ..
        } = scratch;
        let opaque = occluder(&world.tiles, fog_buildings);

        collect_eyes(ecs, fog_current);

        // Eyes that disappeared or moved: remove their old visible set first.
        fog_stale.clear();
        for (&entity, &pos) in &*fog_eyes {
            let current = fog_current
                .binary_search_by_key(&entity, |(entity, _)| *entity)
                .ok()
                .map(|index| fog_current[index].1);
            if current != Some(pos) {
                fog_stale.push((entity, pos));
            }
        }
        for &(entity, pos) in &*fog_stale {
            stamp_eye(
                pos,
                false,
                &opaque,
                fog_visible_tiles,
                fog_counts,
                &mut world.visible,
                &mut world.explored,
            );
            fog_eyes.remove(&entity);
        }

        // New or moved eyes: add their visible set at the current position.
        for &(entity, pos) in &*fog_current {
            if fog_eyes.get(&entity) == Some(&pos) {
                continue;
            }
            stamp_eye(
                pos,
                true,
                &opaque,
                fog_visible_tiles,
                fog_counts,
                &mut world.visible,
                &mut world.explored,
            );
            fog_eyes.insert(entity, pos);
        }
    }

    /// Full fog recompute: clears the refcounts and restamps every eye.
    ///
    /// `explored` stays sticky. This is the correctness fallback (and the
    /// construction/load path); after it runs the incremental state is exactly
    /// what a fresh game would have.
    pub(super) fn rebuild_fog(&mut self) {
        collect_buildings(&self.ecs, &mut self.scratch.fog_buildings);

        let Self {
            ecs,
            world,
            scratch,
            ..
        } = self;
        let Scratch {
            fog_eyes,
            fog_current,
            fog_buildings,
            fog_buildings_prev,
            fog_counts,
            fog_visible_tiles,
            fog_visible_next,
            ..
        } = scratch;
        let opaque = occluder(&world.tiles, fog_buildings);

        fog_counts.fill(0);
        fog_eyes.clear();
        // Double buffer: stamp into `fog_visible_next`, then swap it in.
        fog_visible_next.fill(false);
        collect_eyes(ecs, fog_current);
        for &(entity, pos) in &*fog_current {
            collect_visible_tiles(pos, VISION, &opaque, fog_visible_tiles);
            for &tile in fog_visible_tiles.iter() {
                fog_counts[tile] += 1;
                fog_visible_next[tile] = true;
                world.explored[tile] = true;
            }
            fog_eyes.insert(entity, pos);
        }
        std::mem::swap(&mut world.visible, fog_visible_next);

        fog_buildings_prev.clear();
        fog_buildings_prev.extend_from_slice(fog_buildings);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::map::{MAP_H, MAP_W, TILE_FOREST, TILE_GRASS};

    fn tile_visible_set(eye: Position, radius: i32, walls: &[(i32, i32)]) -> Vec<bool> {
        let mut seen = vec![false; (MAP_W * MAP_H) as usize];
        let mut out = Vec::new();
        let opaque = |x: i32, y: i32| walls.contains(&(x, y));
        collect_visible_tiles(eye, radius, &opaque, &mut out);
        for index in out {
            seen[index] = true;
        }
        seen
    }

    /// Straightforward reference: cast an integer Bresenham ray at every tile
    /// in the radius and keep it when no earlier tile on the line occludes.
    fn brute_force(eye: Position, radius: i32, walls: &[(i32, i32)]) -> Vec<bool> {
        let mut seen = vec![false; (MAP_W * MAP_H) as usize];
        for dy in -radius..=radius {
            for dx in -radius..=radius {
                if dx * dx + dy * dy > radius * radius {
                    continue;
                }
                let tx = eye.x + dx;
                let ty = eye.y + dy;
                if !in_bounds(tx, ty) {
                    continue;
                }
                if ray_clear(eye.x, eye.y, tx, ty, walls) {
                    seen[tile_index(tx, ty)] = true;
                }
            }
        }
        seen
    }

    /// Whether the Bresenham line from `(x0, y0)` to `(x1, y1)` hits no wall
    /// before its target tile (the target itself may be a wall).
    fn ray_clear(x0: i32, y0: i32, x1: i32, y1: i32, walls: &[(i32, i32)]) -> bool {
        let dx = (x1 - x0).abs();
        let dy = -(y1 - y0).abs();
        let sx = if x0 < x1 { 1 } else { -1 };
        let sy = if y0 < y1 { 1 } else { -1 };
        let mut err = dx + dy;
        let (mut x, mut y) = (x0, y0);
        while (x, y) != (x1, y1) {
            let e2 = 2 * err;
            if e2 >= dy {
                err += dy;
                x += sx;
            }
            if e2 <= dx {
                err += dx;
                y += sy;
            }
            if (x, y) != (x1, y1) && walls.contains(&(x, y)) {
                return false;
            }
        }
        true
    }

    fn count_true(tiles: &[bool]) -> usize {
        tiles.iter().filter(|seen| **seen).count()
    }

    #[test]
    fn open_area_is_fully_visible() {
        let eye = Position::new(20, 20);
        let seen = tile_visible_set(eye, 8, &[]);
        let expected: usize = (-8..=8)
            .flat_map(|dy| (-8..=8).map(move |dx| (dx, dy)))
            .filter(|(dx, dy)| dx * dx + dy * dy <= 64)
            .count();
        assert_eq!(count_true(&seen), expected);
        for dy in -8..=8 {
            for dx in -8..=8 {
                if dx * dx + dy * dy <= 64 {
                    assert!(seen[tile_index(eye.x + dx, eye.y + dy)], "({dx}, {dy})");
                }
            }
        }
    }

    #[test]
    fn wall_blocks_sight_behind_it() {
        let eye = Position::new(10, 10);
        let walls: Vec<(i32, i32)> = (0..40).map(|y| (13, y)).collect();
        let seen = tile_visible_set(eye, 10, &walls);

        assert!(seen[tile_index(13, 10)], "the wall itself is visible");
        assert!(seen[tile_index(12, 10)], "the tile in front is visible");
        for x in 14..=20 {
            assert!(!seen[tile_index(x, 10)], "({x}, 10) is behind the wall");
        }
    }

    #[test]
    fn diagonal_corner_behaves_sanely() {
        // A diagonal wall through the eye's diagonal: a fully enclosed cell
        // must stay hidden, while the wall tiles themselves are visible.
        let eye = Position::new(10, 10);
        let walls = [(11, 10), (10, 11), (11, 11)];
        let seen = tile_visible_set(eye, 5, &walls);
        assert!(seen[tile_index(11, 10)]);
        assert!(seen[tile_index(10, 11)]);
        assert!(!seen[tile_index(12, 12)], "diagonal corner leaks through");

        // Symmetric occluders produce a mirror-symmetric result.
        let left = tile_visible_set(eye, 6, &[(12, 9), (12, 10), (12, 11)]);
        let right = tile_visible_set(eye, 6, &[(8, 9), (8, 10), (8, 11)]);
        for dy in -6..=6 {
            for dx in -6..=6 {
                if dx * dx + dy * dy > 36 {
                    continue;
                }
                assert_eq!(
                    left[tile_index(eye.x + dx, eye.y + dy)],
                    right[tile_index(eye.x - dx, eye.y + dy)],
                    "asymmetric at ({dx}, {dy})"
                );
            }
        }
    }

    #[test]
    fn shadowcasting_matches_brute_force_raycast() {
        let eye = Position::new(32, 32);
        let scenarios: [(&str, Vec<(i32, i32)>); 3] = [
            ("open", Vec::new()),
            ("full wall", (0..=64).map(|y| (35, y)).collect()),
            (
                "double wall",
                (0..=64)
                    .flat_map(|y| [(30, y), (34, y)])
                    .collect::<Vec<_>>(),
            ),
        ];
        for (name, walls) in scenarios {
            for radius in [3, 6, 10] {
                let shadow = tile_visible_set(eye, radius, &walls);
                let reference = brute_force(eye, radius, &walls);
                // The wall faces themselves are lit by shadowcasting, while a
                // strict ray reference can hide one wall tile behind another
                // along the same line. What matters is open-space visibility:
                // both must agree exactly there.
                for dy in -radius..=radius {
                    for dx in -radius..=radius {
                        if dx * dx + dy * dy > radius * radius {
                            continue;
                        }
                        let (x, y) = (eye.x + dx, eye.y + dy);
                        if walls.contains(&(x, y)) {
                            continue;
                        }
                        let index = tile_index(x, y);
                        assert_eq!(
                            shadow[index], reference[index],
                            "{name} at radius {radius}, offset ({dx}, {dy})"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn forest_tiles_are_opaque_and_generated() {
        for seed in [0u64, 7, 99, 0xABCD] {
            let game = Game::new(seed);
            let forest = game
                .world
                .tiles
                .iter()
                .filter(|t| **t == TILE_FOREST)
                .count();
            let total = (MAP_W * MAP_H) as usize;
            assert!(forest > 0, "seed {seed} generated no occluding terrain");
            assert!(forest * 2 < total, "seed {seed} is mostly opaque");
            let index = game
                .world
                .tiles
                .iter()
                .position(|t| *t == TILE_FOREST)
                .unwrap();
            let x = index as i32 % MAP_W;
            let y = index as i32 / MAP_W;
            assert!(game.blocks_sight(x, y));
        }
    }

    #[test]
    fn buildings_block_sight() {
        let game = Game::new(3);
        let mut query = game.ecs.query::<(&Position, &Building)>();
        let (pos, _) = query.iter().next().expect("a starting building");
        let pos = *pos;
        drop(query);
        assert!(game.blocks_sight(pos.x, pos.y));
        assert!(!game.blocks_sight(-1, -1));
    }

    #[test]
    fn move_away_and_clear_occluder_restores_visibility() {
        let mut game = Game::new(0x5EED);
        // Isolate a single eye far from every other unit and building.
        let players: Vec<Entity> = game
            .ecs
            .query::<(Entity, &Team, &UnitKind)>()
            .iter()
            .filter(|(_, team, _)| team.0 == PLAYER_TEAM)
            .map(|(entity, _, _)| entity)
            .collect();
        for (offset, entity) in players.iter().enumerate() {
            *game.ecs.get_mut::<Position>(*entity).unwrap() =
                Position::new(200 + (offset as i32 % 20), 200 + (offset as i32 / 20));
        }
        let eye = players[0];
        *game.ecs.get_mut::<Position>(eye).unwrap() = Position::new(20, 20);
        // Clear terrain around the eye, then place one opaque tile.
        for y in 10..=30 {
            for x in 10..=30 {
                game.world.tiles[tile_index(x, y)] = TILE_GRASS;
            }
        }
        game.world.tiles[tile_index(22, 20)] = TILE_FOREST;
        game.rebuild_fog();
        game.tick();
        assert!(game.is_visible(21, 20));
        assert!(!game.is_visible(24, 20), "sight passes through the thicket");

        game.world.tiles[tile_index(22, 20)] = TILE_GRASS;
        // Terrain is static during play, so the fog system only reacts to eye
        // and building changes; a direct terrain edit needs a rebuild.
        game.rebuild_fog();
        assert!(
            game.is_visible(24, 20),
            "clearing the occluder restores sight"
        );
    }

    #[test]
    fn incremental_fog_matches_rebuild_over_many_ticks() {
        for seed in [7u64, 99, 0xABCD] {
            let mut game = Game::new(seed);
            game.select_in_rect(0, 0, MAP_W - 1, MAP_H - 1);
            game.issue_move(128, 128);
            let _ = game.queue_unit(PLAYER_TEAM, UnitKind::Infantry);

            for tick in 0..240 {
                if tick == 120 {
                    game.select_in_rect(0, 0, MAP_W - 1, MAP_H - 1);
                    game.issue_move(32, 32);
                }
                game.tick();
                if tick % 20 == 19 {
                    let visible = game.world.visible.clone();
                    let explored = game.world.explored.clone();
                    game.rebuild_fog();
                    assert_eq!(game.world.visible, visible, "seed {seed} tick {tick}");
                    assert_eq!(game.world.explored, explored, "seed {seed} tick {tick}");
                }
            }
        }
    }

    #[test]
    fn overlapping_eyes_are_refcounted() {
        let mut game = Game::new(31);
        let players: Vec<Entity> = game
            .ecs
            .query::<(Entity, &Team, &UnitKind)>()
            .iter()
            .filter(|(_, team, _)| team.0 == PLAYER_TEAM)
            .map(|(entity, _, _)| entity)
            .collect();
        let (a, b) = (players[0], players[1]);

        let tile = Position::new(10, 10);
        let index = tile_index(tile.x, tile.y);
        *game.ecs.get_mut::<Position>(a).unwrap() = tile;
        *game.ecs.get_mut::<Position>(b).unwrap() = tile;
        game.tick();
        assert_eq!(game.scratch.fog_counts[index], 2);
        assert!(game.world.visible[index]);

        // Moving one eye away must keep the tile visible (one eye remains).
        *game.ecs.get_mut::<Position>(b).unwrap() = Position::new(200, 200);
        game.tick();
        assert_eq!(game.scratch.fog_counts[index], 1);
        assert!(game.world.visible[index]);

        // Moving the last eye away hides it again.
        *game.ecs.get_mut::<Position>(a).unwrap() = Position::new(20, 20);
        game.tick();
        assert_eq!(game.scratch.fog_counts[index], 0);
        assert!(!game.world.visible[index]);
    }

    #[test]
    fn fog_is_deterministic_across_runs() {
        let mut a = Game::new(0xF0F0);
        let mut b = Game::new(0xF0F0);
        a.select_in_rect(0, 0, MAP_W - 1, MAP_H - 1);
        b.select_in_rect(0, 0, MAP_W - 1, MAP_H - 1);
        a.issue_move(128, 128);
        b.issue_move(128, 128);
        for _ in 0..120 {
            a.tick();
            b.tick();
        }
        assert_eq!(a.world.visible, b.world.visible);
        assert_eq!(a.world.explored, b.world.explored);
        assert_eq!(a.checksum(), b.checksum());
    }
}
