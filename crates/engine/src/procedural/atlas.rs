//! Shelf-packed texture atlas: UV rectangles, packing and GPU upload.

use glow::HasContext;
use image::RgbaImage;

use crate::error::EngineError;
use crate::resources::{FilterMode, Resources, Texture2D};

use super::pixels::blit;

/// A normalised UV rectangle inside a shared atlas.
///
/// `(u, v)` is the top-left corner and `(du, dv)` its size, in `[0, 1]`
/// texture space. This matches the `uv: [f32; 4]` field of
/// [`crate::renderer::DrawCommand::Sprite`] exactly.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct UvRect {
    /// Normalised left edge.
    pub u: f32,
    /// Normalised top edge.
    pub v: f32,
    /// Normalised width.
    pub du: f32,
    /// Normalised height.
    pub dv: f32,
}

impl UvRect {
    /// Convert to the `[u, v, du, dv]` form used by sprite draw commands.
    pub fn as_array(self) -> [f32; 4] {
        [self.u, self.v, self.du, self.dv]
    }
}

/// Simple top-left-origin shelf packer.
#[derive(Clone, Debug)]
pub(super) struct ShelfPacker {
    width: u32,
    x: u32,
    y: u32,
    row_height: u32,
}

impl ShelfPacker {
    pub(super) fn new(width: u32) -> Self {
        Self {
            width,
            x: 0,
            y: 0,
            row_height: 0,
        }
    }

    /// Reserve a `w` x `h` slot and return its top-left corner.
    ///
    /// # Panics
    ///
    /// Panics if `w` is wider than the atlas. Silently clipping the image (the
    /// old behaviour) loses content without any signal, so this is a loud
    /// contract violation instead.
    pub(super) fn push(&mut self, w: u32, h: u32) -> (u32, u32) {
        if w == 0 || h == 0 {
            // A zero-size image occupies no space; advancing the shelf for it
            // would waste a whole row.
            return (self.x, self.y);
        }
        assert!(
            w <= self.width,
            "atlas image is {w}px wide but the atlas is only {}px wide; \
             create the AtlasBuilder with a larger width",
            self.width
        );
        if self.x.checked_add(w).is_none_or(|end| end > self.width) {
            self.x = 0;
            self.y = self.y.saturating_add(self.row_height);
            self.row_height = 0;
        }
        let pos = (self.x, self.y);
        // Safe: after a wrap `x == 0` and `w <= width`; otherwise the check
        // above proved `x + w <= width`, so neither can exceed `u32::MAX`.
        self.x += w;
        self.row_height = self.row_height.max(h);
        pos
    }

    pub(super) fn height(&self) -> u32 {
        self.y.saturating_add(self.row_height)
    }
}

/// Incrementally collects in-memory images and packs them into one atlas.
///
/// ```no_run
/// # use notmacro_engine::prelude::*;
/// # #[allow(dead_code)]
/// # fn build(
/// #     gl: &glow::Context,
/// #     resources: &mut Resources,
/// #     tile_image: RgbaImage,
/// #     icon_image: RgbaImage,
/// # ) -> Result<(), EngineError> {
/// let mut builder = AtlasBuilder::new(256);
/// let tile = builder.add(tile_image);
/// let icon = builder.add(icon_image);
/// let atlas = builder.finish(gl, resources, FilterMode::Nearest)?;
/// // later: DrawCommand::Sprite { uv: atlas.uv(tile).as_array(), ... }
/// # let _ = (tile, icon, atlas);
/// # Ok(())
/// # }
/// # fn main() {}
/// ```
pub struct AtlasBuilder {
    width: u32,
    packer: ShelfPacker,
    images: Vec<RgbaImage>,
    rects: Vec<(u32, u32, u32, u32)>,
}

impl AtlasBuilder {
    /// Start a builder with the given atlas width in pixels. Add images no
    /// wider than this value; taller images simply create a new shelf.
    pub fn new(width: u32) -> Self {
        Self {
            width: width.max(1),
            packer: ShelfPacker::new(width.max(1)),
            images: Vec::new(),
            rects: Vec::new(),
        }
    }

    /// Add an image to the atlas and return its stable slot index.
    pub fn add(&mut self, image: RgbaImage) -> usize {
        let (w, h) = image.dimensions();
        let (x, y) = self.packer.push(w, h);
        self.rects.push((x, y, w, h));
        self.images.push(image);
        self.rects.len() - 1
    }

    /// Number of images added so far.
    pub fn len(&self) -> usize {
        self.images.len()
    }

    /// Whether no images have been added yet.
    pub fn is_empty(&self) -> bool {
        self.images.is_empty()
    }

    /// Pack all images into one RGBA buffer, upload it as a GPU texture, and
    /// return the resolved [`Atlas`]. No file I/O is performed.
    pub fn finish(
        self,
        gl: &glow::Context,
        resources: &mut Resources,
        filter: FilterMode,
    ) -> Result<Atlas, EngineError> {
        let height = self.packer.height().max(1);

        // Reject sizes the driver or allocator cannot handle *before* asking
        // `RgbaImage::new` for them: an impossible allocation aborts instead of
        // returning an error.
        let max_texture = unsafe { gl.get_parameter_i32(glow::MAX_TEXTURE_SIZE) };
        if max_texture > 0 {
            let max_texture = max_texture as u32;
            if self.width > max_texture || height > max_texture {
                return Err(EngineError::texture(format!(
                    "atlas is {}x{} but the GL texture limit is {max_texture}",
                    self.width, height
                )));
            }
        }
        let bytes = u64::from(self.width)
            .saturating_mul(u64::from(height))
            .saturating_mul(4);
        if bytes > isize::MAX as u64 {
            return Err(EngineError::texture(
                "atlas dimensions overflow the address space",
            ));
        }

        let mut buffer = RgbaImage::new(self.width, height);
        for (image, &(x, y, _, _)) in self.images.iter().zip(self.rects.iter()) {
            blit(&mut buffer, image, x, y);
        }

        let uv_rects = self
            .rects
            .iter()
            .map(|&(x, y, w, h)| uv_rect(x, y, w, h, self.width, height))
            .collect();

        let texture =
            resources.create_texture(gl, self.width, height, Some(buffer.as_raw()), filter)?;

        Ok(Atlas {
            texture,
            width: self.width,
            height,
            uv_rects,
        })
    }
}

/// Normalised UV rectangle of `(x, y, w, h)` inside a `width` x `height` atlas.
///
/// The size is clamped to the remaining space so float rounding can never make
/// `u + du` or `v + dv` exceed `1.0` (which would sample past the texture edge).
fn uv_rect(x: u32, y: u32, w: u32, h: u32, width: u32, height: u32) -> UvRect {
    let width = width.max(1) as f32;
    let height = height.max(1) as f32;
    let u = (x as f32 / width).clamp(0.0, 1.0);
    let v = (y as f32 / height).clamp(0.0, 1.0);
    UvRect {
        u,
        v,
        du: (w as f32 / width).clamp(0.0, 1.0 - u),
        dv: (h as f32 / height).clamp(0.0, 1.0 - v),
    }
}

/// One uploaded atlas texture plus the UV of every image added to its builder.
#[derive(Clone, Debug)]
pub struct Atlas {
    /// The GPU texture handle.
    pub texture: Texture2D,
    /// Atlas width in pixels.
    pub width: u32,
    /// Atlas height in pixels.
    pub height: u32,
    uv_rects: Vec<UvRect>,
}

impl Atlas {
    /// UV rectangle for the image added at `index` (same index returned by
    /// [`AtlasBuilder::add`]).
    pub fn uv(&self, index: usize) -> UvRect {
        self.uv_rects[index]
    }

    /// The GPU texture handle (convenience alias for [`Atlas::texture`]).
    pub fn texture(&self) -> Texture2D {
        self.texture
    }

    /// Number of images in the atlas.
    pub fn len(&self) -> usize {
        self.uv_rects.len()
    }

    /// Whether the atlas holds no images.
    pub fn is_empty(&self) -> bool {
        self.uv_rects.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use image::RgbaImage;

    use super::{uv_rect, AtlasBuilder, ShelfPacker};

    #[test]
    fn empty_builder_reports_empty() {
        let builder = AtlasBuilder::new(16);
        assert!(builder.is_empty());
        assert_eq!(builder.len(), 0);
        assert_eq!(builder.packer.height(), 0);
    }

    #[test]
    fn zero_size_image_does_not_consume_a_shelf() {
        let mut builder = AtlasBuilder::new(8);
        let zero = builder.add(RgbaImage::new(0, 5));
        let full = builder.add(RgbaImage::new(8, 2));
        assert_eq!(builder.len(), 2);
        assert_eq!(builder.rects[zero], (0, 0, 0, 5));
        // The next image still starts on the first shelf instead of below a
        // zero-width one.
        assert_eq!(builder.rects[full], (0, 0, 8, 2));
        assert_eq!(builder.packer.height(), 2);
    }

    #[test]
    fn uv_rect_rounds_within_the_unit_square() {
        let uv = uv_rect(2, 1, 1, 2, 3, 4);
        assert!((uv.u - 2.0 / 3.0).abs() < 1e-6);
        assert!((uv.du - 1.0 / 3.0).abs() < 1e-6);
        // The last column must not sample past the edge after rounding.
        assert!(uv.u + uv.du <= 1.0);
        assert!(uv.v + uv.dv <= 1.0);
        // A full-size rect covers exactly the whole range.
        let full = uv_rect(0, 0, 8, 8, 8, 8);
        assert_eq!((full.u, full.v, full.du, full.dv), (0.0, 0.0, 1.0, 1.0));
    }

    #[test]
    #[should_panic(expected = "atlas image is 9px wide")]
    fn oversized_image_is_rejected_instead_of_clipped() {
        ShelfPacker::new(8).push(9, 1);
    }

    #[test]
    fn shelves_wrap_and_height_saturates() {
        let mut packer = ShelfPacker::new(8);
        assert_eq!(packer.push(8, 4), (0, 0));
        assert_eq!(packer.push(8, 2), (0, 4));
        assert_eq!(packer.height(), 6);
    }

    #[test]
    fn full_width_image_does_not_wrap_onto_itself() {
        let mut packer = ShelfPacker::new(4);
        assert_eq!(packer.push(4, 1), (0, 0));
        assert_eq!(packer.push(4, 1), (0, 1));
    }
}
