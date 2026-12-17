//! Render-facing views of units, buildings and projectiles.
//!
//! The three draw lists are sorted by entity id for stable draws, so they are
//! cached per simulation tick: drawing many times between ticks reuses the
//! sorted vectors instead of re-querying and re-sorting the ECS every frame.

mod interpolation;

use std::collections::BTreeMap;

use notmacro_engine::prelude::{EntityHandle as Entity, Health, Position};

use interpolation::{lerp_building, lerp_projectile, lerp_sprite, Keyed, ViewLists};

use super::buildings::{Building, BuildingKind};
use super::units::PLAYER_TEAM;
use super::{Game, Projectile, Selected, StableId, Team, UnitKind};

/// Whether an entity of `team` at tile `(x, y)` is a current contact.
///
/// The player's own entities are always known. Enemy units, projectiles and
/// structures are current contacts only while their tile is visible; this is
/// what observation (and therefore what the remembered-structure snapshot)
/// uses.
fn contact_known(game: &Game, x: i32, y: i32, team: u8) -> bool {
    team == PLAYER_TEAM || game.is_visible(x, y)
}

/// Whether a remembered structure of `team` at tile `(x, y)` is displayed.
///
/// Structures are static, so explored ground keeps showing the last-known
/// structure even when it is no longer in sight.
fn structure_known(game: &Game, x: i32, y: i32, team: u8) -> bool {
    team == PLAYER_TEAM || game.is_explored(x, y)
}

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
    /// Last-known appearance of every structure ever observed, by stable id.
    ///
    /// Kept across ticks so hidden structures neither reveal live health nor
    /// vanish when destroyed out of sight.
    remembered_buildings: BTreeMap<u64, BuildingView>,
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

        // Structures are remembered. Capture one only while it is a current
        // contact (own team always), so a hidden building keeps its last-known
        // appearance - including after it is destroyed - instead of leaking
        // live health or a disappearance through the fog.
        for (stable, pos, team, building, health) in game
            .ecs
            .query::<(&StableId, &Position, &Team, &Building, &Health)>()
            .iter()
        {
            if !contact_known(game, pos.x, pos.y, team.0) {
                continue;
            }
            self.remembered_buildings.insert(
                stable.get(),
                BuildingView {
                    x: pos.x as f32,
                    y: pos.y as f32,
                    kind: building.kind(),
                    team: team.0,
                    health: health_fraction(health),
                    id: stable.get(),
                },
            );
        }
        self.buildings.begin_tick(one_tick);
        self.buildings
            .current
            .extend(self.remembered_buildings.values().filter_map(|view| {
                structure_known(game, view.x as i32, view.y as i32, view.team).then_some(Keyed {
                    key: view.id,
                    view: *view,
                })
            }));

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

    /// Calls `f` once per unit the viewer may know about.
    ///
    /// Own units always pass; enemy units pass only while their tile is
    /// visible, so an unseen army never reaches the draw list, the light pass
    /// or the selection overlay.
    ///
    /// The filter runs after interpolation, so a unit that just left vision
    /// can survive for at most one tick of interpolation; the exact fog pass
    /// drawn above it masks that. Positions are floored, not truncated, so a
    /// corrupt negative coordinate cannot land on tile zero.
    pub fn for_each_visible_sprite_interpolated<F: FnMut(SpriteView)>(&self, alpha: f32, mut f: F) {
        self.for_each_sprite_interpolated(alpha, |sprite| {
            if contact_known(
                self,
                sprite.x.floor() as i32,
                sprite.y.floor() as i32,
                sprite.team,
            ) {
                f(sprite);
            }
        });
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

    /// Calls `f` once per structure the viewer may know about: own buildings
    /// always, enemy ones only on explored ground (last-known structures).
    pub fn for_each_visible_building_interpolated<F: FnMut(BuildingView)>(
        &self,
        alpha: f32,
        mut f: F,
    ) {
        self.for_each_building_interpolated(alpha, |building| {
            if structure_known(self, building.x as i32, building.y as i32, building.team) {
                f(building);
            }
        });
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

    /// Calls `f` once per projectile the viewer may know about: own shots
    /// always, enemy shots only while their tile is visible.
    pub fn for_each_visible_projectile_interpolated<F: FnMut(ProjectileView)>(
        &self,
        alpha: f32,
        mut f: F,
    ) {
        self.for_each_projectile_interpolated(alpha, |shot| {
            if contact_known(
                self,
                shot.x.floor() as i32,
                shot.y.floor() as i32,
                shot.team,
            ) {
                f(shot);
            }
        });
    }

    /// Number of units the viewer may know about (see
    /// [`Game::for_each_visible_sprite_interpolated`]).
    pub fn visible_unit_count(&self) -> usize {
        let mut count = 0;
        self.for_each_visible_sprite_interpolated(1.0, |_| count += 1);
        count
    }

    /// Number of in-flight projectiles the viewer may know about.
    pub fn visible_projectile_count(&self) -> usize {
        let mut count = 0;
        self.for_each_visible_projectile_interpolated(1.0, |_| count += 1);
        count
    }
}

#[cfg(test)]
mod tests;
