use super::*;
use notmacro_engine::prelude::{Ecs, Health, Position, Velocity};

use crate::world::TEAM_COUNT;

fn unit(team: u8) -> SavedEntity {
    SavedEntity {
        stable: StableId::new(1),
        position: Some(Position::new(1, 2)),
        velocity: Some(Velocity::default()),
        health: Some(Health::new(10)),
        team: Some(team),
        unit_kind: Some(0),
        selected: Some(false),
        order: Some(Order::Idle),
        cooldown: Some(0),
        ..SavedEntity::default()
    }
}

fn building(team: u8, building_team: u8) -> SavedEntity {
    SavedEntity {
        stable: StableId::new(2),
        position: Some(Position::new(3, 4)),
        health: Some(Health::new(10)),
        team: Some(team),
        building: Some((0, building_team)),
        ..SavedEntity::default()
    }
}

fn projectile(team: u8) -> SavedEntity {
    SavedEntity {
        stable: StableId::new(3),
        position: Some(Position::new(5, 6)),
        velocity: Some(Velocity::default()),
        projectile: Some(Projectile {
            damage: 1,
            team: Team(team),
            ttl: 1,
            target: StableId::new(9),
            fx: 0,
            fy: 0,
        }),
        ..SavedEntity::default()
    }
}

#[test]
fn out_of_range_team_bytes_are_rejected_on_restore() {
    let bad = TEAM_COUNT as u8;
    let mut ecs = Ecs::new();

    for saved in [unit(bad), building(0, bad), projectile(bad)] {
        let error = saved.spawn_into(&mut ecs).expect_err("invalid team");
        assert!(
            matches!(error, PersistenceError::InvalidTag { tag } if tag == bad),
            "unexpected error {error:?}"
        );
    }

    // Valid teams still restore.
    assert!(unit(0).spawn_into(&mut ecs).is_ok());
    assert!(building(1, 1).spawn_into(&mut ecs).is_ok());
    assert!(projectile(1).spawn_into(&mut ecs).is_ok());
}
