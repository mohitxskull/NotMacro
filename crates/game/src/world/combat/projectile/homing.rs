//! Integer homing step for projectiles.

use notmacro_engine::prelude::{Position, Velocity};

use super::PROJECTILE_SPEED_FX;

/// One homing step from fixed-point `(fx, fy)` toward `target` (tile units).
///
/// Returns `None` when the projectile already sits on the target.
///
/// When the remaining distance fits in one step the velocity is the exact
/// remaining offset, so the projectile lands on the target instead of
/// overshooting. Scaling that step would make it bounce around the target
/// forever (the next tick's homing points backwards), never entering the
/// sub-tile hit radius.
///
/// Works for any `i32` target: the offsets are computed in `i128`, which the
/// squared distance of two `i32`-derived coordinates cannot overflow.
pub(super) fn homing_velocity(fx: i32, fy: i32, target: Position) -> Option<Velocity> {
    let dx = i128::from(target.x) * 16 - i128::from(fx);
    let dy = i128::from(target.y) * 16 - i128::from(fy);
    let dist_sq = dx * dx + dy * dy;
    if dist_sq == 0 {
        return None;
    }
    let speed = i128::from(PROJECTILE_SPEED_FX);
    if dist_sq <= speed * speed {
        // |dx| and |dy| are at most the speed here, so the casts fit.
        return Some(Velocity {
            dx: dx as i32,
            dy: dy as i32,
        });
    }
    // Round the length up: with the floored root a step can exceed the speed
    // cap by a fraction of a unit per axis.
    let mut dist = (dist_sq as u128).isqrt() as i128;
    if dist * dist < dist_sq {
        dist += 1;
    }
    Some(Velocity {
        dx: (dx * speed / dist) as i32,
        dy: (dy * speed / dist) as i32,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn distance_sq(fx: i32, fy: i32, target: Position) -> i128 {
        let dx = i128::from(target.x) * 16 - i128::from(fx);
        let dy = i128::from(target.y) * 16 - i128::from(fy);
        dx * dx + dy * dy
    }

    /// Every reachable target offset: the whole nearby tile neighbourhood.
    fn targets() -> impl Iterator<Item = Position> {
        (-8..=8).flat_map(|ty| (-8..=8).map(move |tx| Position::new(tx, ty)))
    }

    #[test]
    fn homing_converges_to_every_nearby_target_without_overshooting() {
        let speed_sq = PROJECTILE_SPEED_FX * PROJECTILE_SPEED_FX;
        for target in targets() {
            let (mut fx, mut fy) = (0, 0);
            let mut steps = 0;
            while let Some(velocity) = homing_velocity(fx, fy, target) {
                let step_sq = i64::from(velocity.dx) * i64::from(velocity.dx)
                    + i64::from(velocity.dy) * i64::from(velocity.dy);
                assert!(step_sq <= speed_sq, "step longer than the speed cap");
                let before = distance_sq(fx, fy, target);
                fx += velocity.dx;
                fy += velocity.dy;
                let after = distance_sq(fx, fy, target);
                assert!(
                    after < before,
                    "homing must strictly approach the target: at ({fx},{fy}) toward {target:?} step {velocity:?} moved {before} -> {after}"
                );
                steps += 1;
                assert!(steps < 128, "homing did not terminate for {target:?}");
            }
            assert_eq!(
                (fx, fy),
                (target.x * 16, target.y * 16),
                "homing must land exactly on {target:?}"
            );
        }
    }

    /// The distances that used to oscillate forever: with a 4-tile step and a
    /// sub-tile hit radius the old scaled step alternated around the target.
    #[test]
    fn homing_reaches_targets_that_used_to_oscillate() {
        for tiles in [1, 2, 3, 5, 7] {
            let target = Position::new(tiles, 0);
            let mut fx = 0;
            while let Some(velocity) = homing_velocity(fx, 0, target) {
                fx += velocity.dx;
            }
            assert_eq!(fx, tiles * 16, "{tiles} tiles");
        }
    }

    #[test]
    fn homing_handles_extreme_target_coordinates() {
        // A Position is any i32, so the offsets must not overflow i64.
        for target in [
            Position::new(i32::MAX, i32::MAX),
            Position::new(i32::MIN, i32::MAX),
            Position::new(i32::MIN, i32::MIN),
        ] {
            let velocity = homing_velocity(0, 0, target).expect("not on the target");
            let step_sq = i64::from(velocity.dx) * i64::from(velocity.dx)
                + i64::from(velocity.dy) * i64::from(velocity.dy);
            assert!(
                step_sq <= PROJECTILE_SPEED_FX * PROJECTILE_SPEED_FX,
                "step longer than the speed cap for {target:?}"
            );
        }
    }
}
