//! Attack logic, projectiles, damage and cooldowns.

mod damage;
mod projectile;

#[cfg(test)]
mod scale;

pub(crate) use damage::attack_range;
