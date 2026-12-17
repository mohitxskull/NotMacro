//! Buildings: HQ and barracks entities, spawning and queries.
//!
//! A building is an entity carrying [`Building`] plus the shared
//! [`Position`], [`Team`] and [`Health`] components, so combat and rendering
//! treat it like any other damageable entity.

use notmacro_engine::prelude::{Ecs, EntityHandle as Entity, Health, Position};

use super::map::MAP_H;
use super::placement;
use super::units::PLAYER_TEAM;
use super::{Game, StableId, Team};

/// Hit points of an HQ.
pub const HQ_HEALTH: i32 = 600;
/// Hit points of a barracks.
pub const BARRACKS_HEALTH: i32 = 300;

/// The building types in the vertical slice.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BuildingKind {
    /// Headquarters: pays income and decides the win/lose condition.
    Hq,
    /// Barracks: required to produce units.
    Barracks,
}

impl BuildingKind {
    /// Stable numeric code for hashing and event payloads.
    pub fn code(self) -> u8 {
        match self {
            BuildingKind::Hq => 0,
            BuildingKind::Barracks => 1,
        }
    }

    /// Starting/maximum hit points for this building type.
    pub fn max_health(self) -> i32 {
        match self {
            BuildingKind::Hq => HQ_HEALTH,
            BuildingKind::Barracks => BARRACKS_HEALTH,
        }
    }
}

/// Marker/data component for a building entity.
///
/// `Position`, `Team` and `Health` live in the shared engine components.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Building {
    kind: BuildingKind,
    team: u8,
}

impl Building {
    /// Creates a building component for `kind` owned by `team`.
    pub const fn new(kind: BuildingKind, team: u8) -> Self {
        Self { kind, team }
    }

    /// The building type.
    pub const fn kind(self) -> BuildingKind {
        self.kind
    }

    /// The owning team.
    pub const fn team(self) -> u8 {
        self.team
    }
}

impl Game {
    /// Spawns one building and returns its entity.
    pub(super) fn spawn_building(
        &mut self,
        kind: BuildingKind,
        team: u8,
        x: i32,
        y: i32,
    ) -> Entity {
        let stable = self.alloc_stable_id();
        let entity = self.ecs.spawn((
            Position::new(x, y),
            Health::new(kind.max_health()),
            Team(team),
            Building::new(kind, team),
            stable,
        ));
        self.register_stable(stable, entity);
        // Keep the shared placement grid in step with the new structure. It is
        // rebuilt from the ECS every tick anyway, but recording it immediately
        // also covers construction-time spawns (the army is placed after the
        // starting buildings) and same-tick queries.
        self.scratch.placement.place_building(entity, kind, x, y);
        entity
    }

    /// Places the starting HQ + barracks for both teams near their armies.
    pub(super) fn spawn_starting_buildings(&mut self) {
        for team in [PLAYER_TEAM, 1u8] {
            let (hq_x, barracks_x) = if team == PLAYER_TEAM {
                (96, 104)
            } else {
                (160, 152)
            };
            self.spawn_building(BuildingKind::Hq, team, hq_x, MAP_H / 2);
            self.spawn_building(BuildingKind::Barracks, team, barracks_x, MAP_H / 2);
        }
    }

    /// Total number of living buildings owned by `team`.
    pub fn building_count(&self, team: u8) -> usize {
        self.ecs
            .query::<(&Building, &Team, &Health)>()
            .iter()
            .filter(|(building, owner, health)| {
                building.team() == team && owner.0 == team && !health.is_dead()
            })
            .count()
    }

    /// Whether a unit or building already occupies tile `(x, y)`.
    ///
    /// Used to reject a build command before it spends minerals: two
    /// structures on one tile would double income or production from a single
    /// map cell. Delegates to the shared placement module so build validation,
    /// spawning and movement agree on what a building blocks.
    pub(super) fn tile_occupied(&self, x: i32, y: i32) -> bool {
        placement::occupied_at(&self.ecs, x, y)
    }

    /// Number of living buildings of one kind owned by `team`.
    pub(super) fn building_count_kind(&self, team: u8, kind: BuildingKind) -> usize {
        count_buildings_of_kind(&self.ecs, team, kind)
    }

    /// The lowest-id living building of `kind` for `team`, with its position.
    pub(super) fn first_building(
        &self,
        team: u8,
        kind: BuildingKind,
    ) -> Option<(Entity, Position)> {
        lowest_building(&self.ecs, team, kind)
    }
}

/// Number of living buildings of one kind owned by `team`.
pub(crate) fn count_buildings_of_kind(ecs: &Ecs, team: u8, kind: BuildingKind) -> usize {
    ecs.query::<(&Building, &Team, &Health)>()
        .iter()
        .filter(|(building, owner, health)| {
            building.team() == team && owner.0 == team && !health.is_dead()
        })
        .filter(|(building, _, _)| building.kind() == kind)
        .count()
}

/// The lowest-id living building of `kind` for `team`, with its position.
pub(crate) fn lowest_building(
    ecs: &Ecs,
    team: u8,
    kind: BuildingKind,
) -> Option<(Entity, Position)> {
    // Lowest *stable* id, not lowest runtime handle: the choice must not change
    // after a save/restore, when hecs hands out fresh ids. A plain query scan
    // with a total-order minimum gives the same answer as ordered iteration
    // without the engine's ordered-iteration scratch allocation.
    let mut found: Option<(StableId, Entity, Position)> = None;
    for (entity, stable, pos, building, owner, health) in ecs
        .query::<(Entity, &StableId, &Position, &Building, &Team, &Health)>()
        .iter()
    {
        if building.team() == team
            && owner.0 == team
            && building.kind() == kind
            && !health.is_dead()
            && found.is_none_or(|(best, _, _)| *stable < best)
        {
            found = Some((*stable, entity, *pos));
        }
    }
    found.map(|(_, entity, pos)| (entity, pos))
}
