//! Render-facing views of units, buildings and projectiles.
//!
//! The three draw lists are sorted by entity id for stable draws, so they are
//! cached per simulation tick: drawing many times between ticks reuses the
//! sorted vectors instead of re-querying and re-sorting the ECS every frame.

use notmacro_engine::prelude::{EntityHandle as Entity, Health, Position};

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
/// exactly once when it changes; drawing is then a plain iteration.
#[derive(Default)]
pub(crate) struct ViewCache {
    tick: Option<u64>,
    sprites: Vec<SpriteView>,
    buildings: Vec<BuildingView>,
    projectiles: Vec<ProjectileView>,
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
        self.tick = Some(tick);
        #[cfg(test)]
        {
            self.rebuilds += 1;
        }

        self.sprites.clear();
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
            .extend(sprites.into_iter().map(|(_, sprite)| sprite));

        self.buildings.clear();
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
            .extend(buildings.into_iter().map(|(_, building)| building));

        self.projectiles.clear();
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
            .extend(shots.into_iter().map(|(_, shot)| shot));
    }
}

impl Game {
    /// Calls `f` once per living unit, ordered by entity id for stable draws.
    pub fn for_each_sprite<F: FnMut(SpriteView)>(&self, mut f: F) {
        let mut cache = self.view_cache.borrow_mut();
        cache.ensure(self);
        for &sprite in &cache.sprites {
            f(sprite);
        }
    }

    /// Calls `f` once per living building, ordered by entity id.
    pub fn for_each_building<F: FnMut(BuildingView)>(&self, mut f: F) {
        let mut cache = self.view_cache.borrow_mut();
        cache.ensure(self);
        for &building in &cache.buildings {
            f(building);
        }
    }

    /// Calls `f` once per in-flight projectile, ordered by entity id.
    pub fn for_each_projectile<F: FnMut(ProjectileView)>(&self, mut f: F) {
        let mut cache = self.view_cache.borrow_mut();
        cache.ensure(self);
        for &shot in &cache.projectiles {
            f(shot);
        }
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
