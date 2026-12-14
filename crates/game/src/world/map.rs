//! Tilemap storage, terrain kinds and procedural terrain generation.

use notmacro_engine::prelude::SplitMix64;

use super::Game;

/// Map width in tiles.
pub const MAP_W: i32 = 256;
/// Map height in tiles.
pub const MAP_H: i32 = 256;

/// Encoded grass tile.
pub const TILE_GRASS: u8 = 0;
/// Encoded dirt tile.
pub const TILE_DIRT: u8 = 1;
/// Encoded road tile.
pub const TILE_ROAD: u8 = 2;
/// Encoded forest tile.
///
/// Forest is passable ground with an opaque canopy: it blocks line of sight
/// (see [`tile_occludes`]) but not movement. It is deliberately *not* a
/// [`TileKind`] variant: the ground under the canopy is grass, so rendering and
/// pathfinding keep using the existing terrain kinds while fog reads the raw
/// tile byte.
pub const TILE_FOREST: u8 = 3;

/// Whether a raw tile byte blocks line of sight.
pub(super) fn tile_occludes(tile: u8) -> bool {
    tile == TILE_FOREST
}

/// The three terrain types. All are passable; roads are cheapest to cross.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TileKind {
    Grass,
    Dirt,
    Road,
}

impl TileKind {
    /// Decodes a tile byte from the map buffer.
    ///
    /// Forest decodes to grass: its canopy is a sight blocker, not a
    /// different walkable surface.
    pub fn from_u8(value: u8) -> Self {
        match value {
            TILE_DIRT => TileKind::Dirt,
            TILE_ROAD => TileKind::Road,
            _ => TileKind::Grass,
        }
    }

    /// Encodes this tile as a byte.
    pub fn as_u8(self) -> u8 {
        match self {
            TileKind::Grass => TILE_GRASS,
            TileKind::Dirt => TILE_DIRT,
            TileKind::Road => TILE_ROAD,
        }
    }

    /// Relative movement cost used by the flow field.
    pub fn move_cost(self) -> u32 {
        match self {
            TileKind::Road => 1,
            TileKind::Grass => 3,
            TileKind::Dirt => 6,
        }
    }
}

impl Game {
    /// Terrain kind at `(x, y)`. Out-of-bounds coordinates yield grass.
    pub fn tile_at(&self, x: i32, y: i32) -> TileKind {
        if !in_bounds(x, y) {
            return TileKind::Grass;
        }
        TileKind::from_u8(self.world.tiles[tile_index(x, y)])
    }

    // --- Procedural generation -------------------------------------------------

    pub(super) fn generate_map(&mut self) {
        let seed = self.sim.seed;
        for y in 0..MAP_H {
            for x in 0..MAP_W {
                self.world.tiles.push(generate_tile(seed, x, y));
            }
        }
    }
}

pub(super) fn in_bounds(x: i32, y: i32) -> bool {
    x >= 0 && y >= 0 && x < MAP_W && y < MAP_H
}

pub(super) fn tile_index(x: i32, y: i32) -> usize {
    (y as usize) * (MAP_W as usize) + (x as usize)
}

/// SplitMix64's golden-ratio increment.
///
/// [`SplitMix64::mix`] adds it before the avalanche; the coordinate fold below
/// also uses it, and subtracting it again preserves the historical tile hash
/// exactly.
const SPLITMIX_GAMMA: u64 = 0x9e37_79b9_7f4a_7c15;
/// SplitMix64's first avalanche multiplier, used by the coordinate fold.
const SPLITMIX_MIX_A: u64 = 0xbf58_476d_1ce4_e5b9;

/// Mixes two coordinates and a seed into a `u64` (splitmix64 finalizer).
fn hash2(seed: u64, x: i32, y: i32) -> u64 {
    let value = seed
        ^ (x as i64 as u64).wrapping_mul(SPLITMIX_GAMMA)
        ^ (y as i64 as u64).wrapping_mul(SPLITMIX_MIX_A);
    // `mix` adds `SPLITMIX_GAMMA` before avalanching, so undo that first.
    SplitMix64::mix(value.wrapping_sub(SPLITMIX_GAMMA))
}

fn smoothstep(t: u32) -> u32 {
    // t is in 0..=256; result is in 0..=256.
    ((t as u64 * t as u64 * (768 - 2 * t as u64)) / (256 * 256)) as u32
}

fn lerp_u16(a: u32, b: u32, t: u32) -> u32 {
    let interpolated = a as i64 + ((b as i64 - a as i64) * t as i64) / 256;
    interpolated.clamp(0, 65_535) as u32
}

/// Integer value noise in `0..=65535` with smooth fixed-point interpolation.
fn value_noise(seed: u64, x: i32, y: i32, period: i32) -> u32 {
    let cell_x = x.div_euclid(period);
    let cell_y = y.div_euclid(period);
    let tx = smoothstep((x.rem_euclid(period) as u32 * 256) / period as u32);
    let ty = smoothstep((y.rem_euclid(period) as u32 * 256) / period as u32);

    let v00 = (hash2(seed, cell_x, cell_y) & 0xffff) as u32;
    let v10 = (hash2(seed, cell_x + 1, cell_y) & 0xffff) as u32;
    let v01 = (hash2(seed, cell_x, cell_y + 1) & 0xffff) as u32;
    let v11 = (hash2(seed, cell_x + 1, cell_y + 1) & 0xffff) as u32;

    lerp_u16(lerp_u16(v00, v10, tx), lerp_u16(v01, v11, tx), ty)
}

fn generate_tile(seed: u64, x: i32, y: i32) -> u8 {
    // Contours of a slow noise field become winding roads; a faster field
    // paints dirt patches and an independent field grows opaque forest
    // thickets. Everything is deterministic integer math.
    let ridge = value_noise(seed ^ 0x9e37_79b9_7f4a_7c15, x, y, 48);
    let terrain = value_noise(seed ^ 0x94d0_49bb_1331_11eb, x, y, 16);
    let thicket = value_noise(seed ^ 0xc2b2_ae3d_27d4_eb4f, x, y, 20);
    if ridge.abs_diff(32_768) < 1_300 {
        TILE_ROAD
    } else if thicket > 56_000 {
        TILE_FOREST
    } else if terrain > 40_000 {
        TILE_DIRT
    } else {
        TILE_GRASS
    }
}
