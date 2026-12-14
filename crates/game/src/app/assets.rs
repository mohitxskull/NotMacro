//! Game-owned procedural content: the RTS sprite, terrain and font atlas.
//!
//! The engine only ships generic primitives ([`AtlasBuilder`], pixel helpers and
//! the bitmap-font table); everything genre-specific is generated here.

use notmacro_engine::prelude::glow::Context;
use notmacro_engine::prelude::rand::{RngExt, SeedableRng};
use notmacro_engine::prelude::rand_chacha::ChaCha8Rng;
use notmacro_engine::prelude::EngineError;
use notmacro_engine::prelude::{
    add_font, filled_circle, filled_rect, glyph_table, put, thick_line, AtlasBuilder, GlyphTable,
    RgbaImage, UvRect,
};
use notmacro_engine::prelude::{FilterMode, Resources, Texture2D};

/// One atlas plus the UV rectangles the RTS renderer and UI need.
#[derive(Clone, Debug)]
pub(super) struct Assets {
    /// The single shared atlas texture.
    pub(super) atlas: Texture2D,
    /// Top-down humanoid sprite (32x32, neutral so it can be tinted).
    pub(super) infantry: UvRect,
    /// Top-down vehicle sprite (32x32, neutral so it can be tinted).
    pub(super) tank: UvRect,
    /// Tileable grass tile (32x32).
    pub(super) grass: UvRect,
    /// Tileable dirt tile (32x32).
    pub(super) dirt: UvRect,
    /// Tileable road tile (32x32).
    pub(super) road: UvRect,
    /// Dense ASCII glyph table baked into the same atlas.
    glyphs: GlyphTable,
}

impl Assets {
    /// The atlas handle.
    pub(super) fn atlas_handle(&self) -> Texture2D {
        self.atlas
    }

    /// Look up the full UV rect of a font glyph.
    pub(super) fn glyph(&self, c: char) -> Option<UvRect> {
        self.glyphs.glyph(c)
    }
}

/// Generates the RTS content, uploads it as one atlas and returns its UVs.
///
/// The same `seed` always yields byte-identical output. All GPU calls are made
/// on the calling (main) thread while the context is current.
pub(super) fn build(
    gl: &Context,
    resources: &mut Resources,
    seed: u64,
) -> Result<Assets, EngineError> {
    let mut rng = ChaCha8Rng::seed_from_u64(seed);

    let mut builder = AtlasBuilder::new(256);
    let infantry = builder.add(make_infantry(&mut rng));
    let tank = builder.add(make_tank(&mut rng));
    let grass = builder.add(make_grass(&mut rng));
    let dirt = builder.add(make_dirt(&mut rng));
    let road = builder.add(make_road(&mut rng));
    let font_slots = add_font(&mut builder);

    let atlas = builder.finish(gl, resources, FilterMode::Nearest)?;
    let glyphs = glyph_table(&atlas, &font_slots);

    Ok(Assets {
        atlas: atlas.texture,
        infantry: atlas.uv(infantry),
        tank: atlas.uv(tank),
        grass: atlas.uv(grass),
        dirt: atlas.uv(dirt),
        road: atlas.uv(road),
        glyphs,
    })
}

// ---------------------------------------------------------------------------
// Unit sprites (neutral colours so the renderer's `color` tint can recolour
// them; a small warm accent makes them readable with a neutral tint)
// ---------------------------------------------------------------------------

fn make_infantry(rng: &mut ChaCha8Rng) -> RgbaImage {
    let mut img = RgbaImage::new(32, 32);
    // Small per-pixel jitter keeps repeated sprites from looking perfectly flat.
    let jitter = rng.random_range(-6.0..6.0) as i16;
    let shade = |v: u8| (v as i16 + jitter).clamp(0, 255) as u8;
    // Weapon poking out above the figure.
    thick_line(
        &mut img,
        16,
        3,
        16,
        13,
        2,
        [shade(55), shade(58), shade(62), 255],
    );
    // Shoulders / body.
    filled_rect(
        &mut img,
        9,
        15,
        23,
        22,
        [shade(115), shade(120), shade(126), 255],
    );
    filled_circle(&mut img, 16, 16, 7, [shade(92), shade(98), shade(104), 255]);
    // Head.
    filled_circle(
        &mut img,
        16,
        14,
        4,
        [shade(210), shade(214), shade(220), 255],
    );
    // Accent band.
    filled_rect(&mut img, 14, 12, 18, 13, [235, 185, 70, 255]);
    img
}

fn make_tank(rng: &mut ChaCha8Rng) -> RgbaImage {
    let mut img = RgbaImage::new(32, 32);
    let jitter = rng.random_range(-6.0..6.0) as i16;
    let shade = |v: u8| (v as i16 + jitter).clamp(0, 255) as u8;
    // Treads.
    filled_rect(
        &mut img,
        5,
        4,
        10,
        28,
        [shade(48), shade(51), shade(55), 255],
    );
    filled_rect(
        &mut img,
        22,
        4,
        27,
        28,
        [shade(48), shade(51), shade(55), 255],
    );
    for y in (6..28).step_by(4) {
        filled_rect(
            &mut img,
            5,
            y,
            10,
            y,
            [shade(70), shade(74), shade(78), 255],
        );
        filled_rect(
            &mut img,
            22,
            y,
            27,
            y,
            [shade(70), shade(74), shade(78), 255],
        );
    }
    // Hull, barrel and turret.
    filled_rect(
        &mut img,
        10,
        6,
        22,
        26,
        [shade(112), shade(118), shade(124), 255],
    );
    filled_rect(
        &mut img,
        14,
        1,
        18,
        13,
        [shade(78), shade(82), shade(87), 255],
    );
    filled_circle(
        &mut img,
        16,
        16,
        6,
        [shade(155), shade(161), shade(168), 255],
    );
    // Accent on the turret.
    filled_rect(&mut img, 15, 15, 17, 16, [235, 185, 70, 255]);
    img
}

// ---------------------------------------------------------------------------
// Tileable terrain (wrapped value noise keeps opposite edges seamless)
// ---------------------------------------------------------------------------

const NOISE_GRID: usize = 8;
const TILE_SIZE: u32 = 32;

fn make_lattice(rng: &mut ChaCha8Rng) -> Vec<f32> {
    (0..NOISE_GRID * NOISE_GRID)
        .map(|_| rng.random_range(0.0..1.0))
        .collect()
}

fn tileable_noise(lattice: &[f32], px: u32, py: u32) -> f32 {
    let gx = px as f32 * NOISE_GRID as f32 / TILE_SIZE as f32;
    let gy = py as f32 * NOISE_GRID as f32 / TILE_SIZE as f32;
    let x0 = gx.floor() as usize;
    let y0 = gy.floor() as usize;
    let fx = gx - x0 as f32;
    let fy = gy - y0 as f32;
    let sx = fx * fx * (3.0 - 2.0 * fx);
    let sy = fy * fy * (3.0 - 2.0 * fy);
    let at = |x: usize, y: usize| lattice[(y % NOISE_GRID) * NOISE_GRID + (x % NOISE_GRID)];
    let a = at(x0, y0);
    let b = at(x0 + 1, y0);
    let c = at(x0, y0 + 1);
    let d = at(x0 + 1, y0 + 1);
    let top = a + (b - a) * sx;
    let bottom = c + (d - c) * sx;
    top + (bottom - top) * sy
}

fn terrain_from_noise(lattice: &[f32], base: [u8; 3], spread: f32) -> RgbaImage {
    let mut img = RgbaImage::new(TILE_SIZE, TILE_SIZE);
    for y in 0..TILE_SIZE {
        for x in 0..TILE_SIZE {
            let n = tileable_noise(lattice, x, y) - 0.5;
            let delta = (n * spread * 2.0).round() as i16;
            let channel = |v: u8| (v as i16 + delta).clamp(0, 255) as u8;
            put(
                &mut img,
                x,
                y,
                [channel(base[0]), channel(base[1]), channel(base[2]), 255],
            );
        }
    }
    img
}

fn make_grass(rng: &mut ChaCha8Rng) -> RgbaImage {
    let lattice = make_lattice(rng);
    let mut img = terrain_from_noise(&lattice, [72, 116, 64], 26.0);
    for y in 0..TILE_SIZE {
        for x in 0..TILE_SIZE {
            if tileable_noise(&lattice, (x + 11) % TILE_SIZE, (y + 7) % TILE_SIZE) > 0.78 {
                put(&mut img, x, y, [52, 92, 48, 255]);
            }
        }
    }
    img
}

fn make_dirt(rng: &mut ChaCha8Rng) -> RgbaImage {
    let lattice = make_lattice(rng);
    let mut img = terrain_from_noise(&lattice, [124, 96, 68], 24.0);
    for y in 0..TILE_SIZE {
        for x in 0..TILE_SIZE {
            if tileable_noise(&lattice, (x + 19) % TILE_SIZE, (y + 3) % TILE_SIZE) < 0.22 {
                put(&mut img, x, y, [96, 74, 52, 255]);
            }
        }
    }
    img
}

fn make_road(rng: &mut ChaCha8Rng) -> RgbaImage {
    let lattice = make_lattice(rng);
    let mut img = terrain_from_noise(&lattice, [112, 112, 118], 18.0);
    // Horizontal bands and dashes; positions wrap so the tile seams match.
    for y in 0..TILE_SIZE {
        for x in 0..TILE_SIZE {
            let n = tileable_noise(&lattice, x, y);
            let band = (7..=9).contains(&y) || (22..=24).contains(&y);
            let dash = (15..=17).contains(&y) && ((x / 6) % 2 == 0);
            if band {
                let v = (88.0 + n * 18.0) as u8;
                put(&mut img, x, y, [v, v, 94, 255]);
            } else if dash {
                put(&mut img, x, y, [196, 186, 120, 255]);
            }
        }
    }
    img
}
