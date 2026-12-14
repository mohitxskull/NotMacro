//! 5x7 bitmap font: glyph data, drawing and UV lookup.

use image::RgbaImage;

use super::pixels::put;
use super::{Atlas, AtlasBuilder, UvRect};

/// Width of one baked glyph cell in pixels (5 columns plus 1 padding).
pub const GLYPH_W: u32 = 6;
/// Height of one baked glyph cell in pixels (7 rows plus 1 padding).
pub const GLYPH_H: u32 = 8;

/// Uppercase letters, digits and a small punctuation set.
pub const FONT: &[(char, [&str; 7])] = &[
    (
        'A',
        [
            ".###.", "#...#", "#...#", "#####", "#...#", "#...#", "#...#",
        ],
    ),
    (
        'B',
        [
            "####.", "#...#", "#...#", "####.", "#...#", "#...#", "####.",
        ],
    ),
    (
        'C',
        [
            ".####", "#....", "#....", "#....", "#....", "#....", ".####",
        ],
    ),
    (
        'D',
        [
            "####.", "#...#", "#...#", "#...#", "#...#", "#...#", "####.",
        ],
    ),
    (
        'E',
        [
            "#####", "#....", "#....", "####.", "#....", "#....", "#####",
        ],
    ),
    (
        'F',
        [
            "#####", "#....", "#....", "####.", "#....", "#....", "#....",
        ],
    ),
    (
        'G',
        [
            ".####", "#....", "#....", "#.###", "#...#", "#...#", ".###.",
        ],
    ),
    (
        'H',
        [
            "#...#", "#...#", "#...#", "#####", "#...#", "#...#", "#...#",
        ],
    ),
    (
        'I',
        [
            "#####", "..#..", "..#..", "..#..", "..#..", "..#..", "#####",
        ],
    ),
    (
        'J',
        [
            "..###", "...#.", "...#.", "...#.", "...#.", "#..#.", ".##..",
        ],
    ),
    (
        'K',
        [
            "#...#", "#..#.", "#.#..", "##...", "#.#..", "#..#.", "#...#",
        ],
    ),
    (
        'L',
        [
            "#....", "#....", "#....", "#....", "#....", "#....", "#####",
        ],
    ),
    (
        'M',
        [
            "#...#", "##.##", "#.#.#", "#.#.#", "#...#", "#...#", "#...#",
        ],
    ),
    (
        'N',
        [
            "#...#", "##..#", "#.#.#", "#..##", "#...#", "#...#", "#...#",
        ],
    ),
    (
        'O',
        [
            ".###.", "#...#", "#...#", "#...#", "#...#", "#...#", ".###.",
        ],
    ),
    (
        'P',
        [
            "####.", "#...#", "#...#", "####.", "#....", "#....", "#....",
        ],
    ),
    (
        'Q',
        [
            ".###.", "#...#", "#...#", "#...#", "#.#.#", "#..#.", ".##.#",
        ],
    ),
    (
        'R',
        [
            "####.", "#...#", "#...#", "####.", "#.#..", "#..#.", "#...#",
        ],
    ),
    (
        'S',
        [
            ".####", "#....", "#....", ".###.", "....#", "....#", "####.",
        ],
    ),
    (
        'T',
        [
            "#####", "..#..", "..#..", "..#..", "..#..", "..#..", "..#..",
        ],
    ),
    (
        'U',
        [
            "#...#", "#...#", "#...#", "#...#", "#...#", "#...#", ".###.",
        ],
    ),
    (
        'V',
        [
            "#...#", "#...#", "#...#", "#...#", "#...#", ".#.#.", "..#..",
        ],
    ),
    (
        'W',
        [
            "#...#", "#...#", "#...#", "#.#.#", "#.#.#", "##.##", "#...#",
        ],
    ),
    (
        'X',
        [
            "#...#", "#...#", ".#.#.", "..#..", ".#.#.", "#...#", "#...#",
        ],
    ),
    (
        'Y',
        [
            "#...#", "#...#", ".#.#.", "..#..", "..#..", "..#..", "..#..",
        ],
    ),
    (
        'Z',
        [
            "#####", "....#", "...#.", "..#..", ".#...", "#....", "#####",
        ],
    ),
    (
        '0',
        [
            ".###.", "#...#", "#..##", "#.#.#", "##..#", "#...#", ".###.",
        ],
    ),
    (
        '1',
        [
            "..#..", ".##..", "..#..", "..#..", "..#..", "..#..", "#####",
        ],
    ),
    (
        '2',
        [
            ".###.", "#...#", "....#", "...#.", "..#..", ".#...", "#####",
        ],
    ),
    (
        '3',
        [
            "####.", "....#", "....#", ".###.", "....#", "....#", "####.",
        ],
    ),
    (
        '4',
        [
            "...#.", "..##.", ".#.#.", "#..#.", "#####", "...#.", "...#.",
        ],
    ),
    (
        '5',
        [
            "#####", "#....", "#....", "####.", "....#", "....#", "####.",
        ],
    ),
    (
        '6',
        [
            ".###.", "#....", "#....", "####.", "#...#", "#...#", ".###.",
        ],
    ),
    (
        '7',
        [
            "#####", "....#", "...#.", "..#..", "..#..", "..#..", "..#..",
        ],
    ),
    (
        '8',
        [
            ".###.", "#...#", "#...#", ".###.", "#...#", "#...#", ".###.",
        ],
    ),
    (
        '9',
        [
            ".###.", "#...#", "#...#", ".####", "....#", "....#", ".###.",
        ],
    ),
    (
        ' ',
        [
            ".....", ".....", ".....", ".....", ".....", ".....", ".....",
        ],
    ),
    (
        '.',
        [
            ".....", ".....", ".....", ".....", ".....", ".##..", ".##..",
        ],
    ),
    (
        ',',
        [
            ".....", ".....", ".....", ".....", ".##..", ".##..", ".#...",
        ],
    ),
    (
        '!',
        [
            "..#..", "..#..", "..#..", "..#..", "..#..", ".....", "..#..",
        ],
    ),
    (
        '?',
        [
            ".###.", "#...#", "....#", "...#.", "..#..", ".....", "..#..",
        ],
    ),
    (
        ':',
        [
            ".....", "..#..", "..#..", ".....", "..#..", "..#..", ".....",
        ],
    ),
    (
        ';',
        [
            ".....", "..#..", "..#..", ".....", "..#..", "..#..", ".#...",
        ],
    ),
    (
        '-',
        [
            ".....", ".....", ".....", "#####", ".....", ".....", ".....",
        ],
    ),
    (
        '\'',
        [
            "..#..", "..#..", ".....", ".....", ".....", ".....", ".....",
        ],
    ),
    (
        '/',
        [
            "....#", "....#", "...#.", "..#..", ".#...", "#....", "#....",
        ],
    ),
];

/// Dense ASCII glyph table: index is the character code (`0..128`).
///
/// A flat array keeps per-glyph lookup to a bounds check and one load, with no
/// hashing on the text hot path. Non-ASCII characters return `None`.
#[derive(Clone, Debug)]
pub struct GlyphTable {
    uvs: [Option<UvRect>; 128],
}

impl Default for GlyphTable {
    fn default() -> Self {
        Self::new()
    }
}

impl GlyphTable {
    /// Creates an empty table (every character missing).
    pub fn new() -> Self {
        Self { uvs: [None; 128] }
    }

    /// Records the UV rect of `c`. Characters outside the ASCII range are
    /// ignored, since the table is dense over `0..128`.
    pub fn insert(&mut self, c: char, uv: UvRect) {
        let index = c as usize;
        if index < self.uvs.len() {
            self.uvs[index] = Some(uv);
        }
    }

    /// Look up the UV rect of a character in the baked bitmap font.
    ///
    /// Supports `A-Z`, `0-9` and `.,!?:;-'/` plus space. Returns `None` for
    /// characters outside that set.
    pub fn char_uv(&self, c: char) -> Option<(f32, f32, f32, f32)> {
        self.glyph(c).map(|r| (r.u, r.v, r.du, r.dv))
    }

    /// Look up the full UV rect of a font glyph.
    ///
    /// The table is indexed directly by character code, so this is a bounds
    /// check and an array load rather than a hash lookup. Characters outside
    /// the ASCII range (`>= 128`) are not baked and return `None`.
    pub fn glyph(&self, c: char) -> Option<UvRect> {
        let code = c as u32;
        if code < self.uvs.len() as u32 {
            self.uvs[code as usize]
        } else {
            None
        }
    }
}

/// Adds every glyph in [`FONT`] to `builder` and returns `(char, slot)` pairs.
///
/// Feed the pairs to [`glyph_table`] after [`AtlasBuilder::finish`] resolves the
/// atlas UVs.
pub fn add_font(builder: &mut AtlasBuilder) -> Vec<(char, usize)> {
    FONT.iter()
        .map(|&(c, rows)| (c, builder.add(glyph_image(&rows))))
        .collect()
}

/// Builds a [`GlyphTable`] from `(char, slot)` pairs and a finished atlas.
pub fn glyph_table(atlas: &Atlas, slots: &[(char, usize)]) -> GlyphTable {
    let mut table = GlyphTable::new();
    for &(c, slot) in slots {
        table.insert(c, atlas.uv(slot));
    }
    table
}

/// Renders one 5x7 glyph row set into a padded RGBA cell.
pub fn glyph_image(rows: &[&str; 7]) -> RgbaImage {
    let mut img = RgbaImage::new(GLYPH_W, GLYPH_H);
    for (y, row) in rows.iter().enumerate() {
        for (x, ch) in row.bytes().enumerate() {
            if ch == b'#' {
                put(&mut img, x as u32, y as u32, [255, 255, 255, 255]);
            }
        }
    }
    img
}
