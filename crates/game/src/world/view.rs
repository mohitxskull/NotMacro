//! Render-facing views of units, buildings and projectiles.
//!
//! The three draw lists are sorted by entity id for stable draws, so they are
//! cached per simulation tick: drawing many times between ticks reuses the
//! sorted vectors instead of re-querying and re-sorting the ECS every frame.

mod interpolation;

use notmacro_engine::prelude::{EntityHandle as Entity, Health, Position};

use interpolation::{lerp_building, lerp_projectile, lerp_sprite, Keyed, ViewLists};

use super::buildings::{Building, BuildingKind};
use super::{Game, Projectile, Selected, StableId, Team, UnitKind};

/// Render-facing appearance of one unit. The `f32` fields are interpolation
/// hints only; they must never be fed back into simulation math.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpriteView {
    pub x: f32,
    pub y: f32,
    pub kind: UnitKind,
    pub team: u8,
    /// Health fraction in `0.0..=1.0`.
    pub health: f32,
    pub selected: bool,
    /// Stable entity id, used only as a deterministic draw tie-break.
    pub id: u64,
}

/// Render-facing appearance of one building.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BuildingView {
    pub x: f32,
    pub y: f32,
    pub kind: BuildingKind,
    pub team: u8,
    /// Health fraction in `0.0..=1.0`.
    pub health: f32,
    /// Stable entity id, used only as a deterministic draw tie-break.
    pub id: u64,
}

/// Render-facing appearance of one in-flight projectile.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ProjectileView {
    pub x: f32,
    pub y: f32,
    pub team: u8,
}

fn health_fraction(health: &Health) -> f32 {
    if health.max > 0 {
        (health.current as f32 / health.max as f32).clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// Tick-keyed cache of the sorted draw lists.
///
/// `tick` is the simulation tick the lists were built from. They are rebuilt
/// exactly once when it changes; drawing is then a plain iteration. The
/// previous tick's lists are kept so rendering can interpolate between ticks
/// (see [`Game::for_each_sprite_interpolated`]). The cache is presentation
/// data: it is never hashed or fed back into the simulation.
#[derive(Default)]
pub(crate) struct ViewCache {
    tick: Option<u64>,
    sprites: ViewLists<SpriteView>,
    buildings: ViewLists<BuildingView>,
    projectiles: ViewLists<ProjectileView>,
    /// Number of rebuilds, tracked only for tests.
    #[cfg(test)]
    rebuilds: u64,
}

impl ViewCache {
    /// Number of times the cached lists were rebuilt (test instrumentation).
    #[cfg(test)]
    pub(crate) fn rebuilds(&self) -> u64 {
        self.rebuilds
    }

    /// Rebuilds every list if the simulation tick changed.
    fn ensure(&mut self, game: &Game) {
        let tick = game.sim.tick;
        if self.tick == Some(tick) {
            return;
        }
        // Only a single elapsed tick leaves the last list exactly one tick
        // behind; a bigger jump (stall, restart, replay seek) cannot be
        // interpolated without inventing intermediate states.
        let one_tick = self.tick == tick.checked_sub(1);
        self.tick = Some(tick);
        #[cfg(test)]
        {
            self.rebuilds += 1;
        }

        self.sprites.begin_tick(one_tick);
        let mut sprites: Vec<(u64, SpriteView)> = game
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
        sprites.sort_by_key(|(key, _)| *key);
        self.sprites
            .current
            .extend(sprites.into_iter().map(|(key, view)| Keyed { key, view }));

        self.buildings.begin_tick(one_tick);
        let mut buildings: Vec<(u64, BuildingView)> = game
            .ecs
            .query::<(Entity, &StableId, &Position, &Team, &Building, &Health)>()
            .iter()
            .map(|(entity, stable, pos, team, building, health)| {
                (
                    entity.to_bits().get(),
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
        buildings.sort_by_key(|(key, _)| *key);
        self.buildings
            .current
            .extend(buildings.into_iter().map(|(key, view)| Keyed { key, view }));

        self.projectiles.begin_tick(one_tick);
        let mut shots: Vec<(u64, ProjectileView)> = game
            .ecs
            .query::<(Entity, &Position, &Team, &Projectile)>()
            .iter()
            .map(|(entity, pos, team, _)| {
                (
                    entity.to_bits().get(),
                    ProjectileView {
                        x: pos.x as f32,
                        y: pos.y as f32,
                        team: team.0,
                    },
                )
            })
            .collect();
        shots.sort_by_key(|(key, _)| *key);
        self.projectiles
            .current
            .extend(shots.into_iter().map(|(key, view)| Keyed { key, view }));
    }
}

impl Game {
    /// Calls `f` once per living unit, ordered by entity id for stable draws.
    ///
    /// Equivalent to [`Game::for_each_sprite_interpolated`] with `alpha = 1`.
    pub fn for_each_sprite<F: FnMut(SpriteView)>(&self, f: F) {
        self.for_each_sprite_interpolated(1.0, f);
    }

    /// Calls `f` once per living unit, interpolating positions between the
    /// previous and current fixed tick.
    ///
    /// `alpha` comes from `Simulation::interpolation_alpha()` (the accumulator
    /// divided by the tick length): `0` draws the previous tick's position and
    /// `1` the current one. The result is presentation-only - the cache is only
    /// read, never written back into the ECS - so it cannot affect simulation
    /// state, the RNG or the state checksum.
    pub fn for_each_sprite_interpolated<F: FnMut(SpriteView)>(&self, alpha: f32, f: F) {
        let mut cache = self.view_cache.borrow_mut();
        cache.ensure(self);
        cache.sprites.for_each(alpha, lerp_sprite, f);
    }

    /// Calls `f` once per living building, ordered by entity id.
    pub fn for_each_building<F: FnMut(BuildingView)>(&self, f: F) {
        self.for_each_building_interpolated(1.0, f);
    }

    /// Interpolated counterpart of [`Game::for_each_building`].
    pub fn for_each_building_interpolated<F: FnMut(BuildingView)>(&self, alpha: f32, f: F) {
        let mut cache = self.view_cache.borrow_mut();
        cache.ensure(self);
        cache.buildings.for_each(alpha, lerp_building, f);
    }

    /// Calls `f` once per in-flight projectile, ordered by entity id.
    pub fn for_each_projectile<F: FnMut(ProjectileView)>(&self, f: F) {
        self.for_each_projectile_interpolated(1.0, f);
    }

    /// Interpolated counterpart of [`Game::for_each_projectile`].
    pub fn for_each_projectile_interpolated<F: FnMut(ProjectileView)>(&self, alpha: f32, f: F) {
        let mut cache = self.view_cache.borrow_mut();
        cache.ensure(self);
        cache.projectiles.for_each(alpha, lerp_projectile, f);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn collect_sprites(game: &Game) -> Vec<SpriteView> {
        let mut out = Vec::new();
        game.for_each_sprite(|sprite| out.push(sprite));
        out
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

        let mut expected_buildings: Vec<(u64, BuildingView)> = game
            .ecs
            .query::<(Entity, &StableId, &Position, &Team, &Building, &Health)>()
            .iter()
            .map(|(entity, stable, pos, team, building, health)| {
                (
                    entity.to_bits().get(),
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
}
