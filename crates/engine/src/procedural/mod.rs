//! Generic procedural content bakery.
//!
//! Everything here is generated in memory at runtime as `image::RgbaImage`
//! CPU buffers and then uploaded through [`crate::resources::Resources`].
//! **No files are ever loaded** — `image` is used purely as an in-memory pixel
//! container (and could be used for optional debug PNG dumps by a tool).
//!
//! The engine-facing primitives are [`AtlasBuilder`] and [`GlyphTable`]:
//! add any number of RGBA images and they are shelf-packed into one texture;
//! [`Atlas::uv`] resolves each image to a UV rectangle. This module deliberately
//! ships no game content: a game builds its own sprites, tiles and font atlas
//! from these primitives (see [`add_font`] and [`glyph_table`] for the generic
//! bitmap-font path).

mod atlas;
mod font;
mod pixels;

#[cfg(test)]
mod tests;

pub use atlas::{Atlas, AtlasBuilder, UvRect};
pub use font::{add_font, glyph_image, glyph_table, GlyphTable, FONT, GLYPH_H, GLYPH_W};
pub use image::RgbaImage;
pub use pixels::{blit, filled_circle, filled_rect, put, thick_line};
