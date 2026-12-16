//! Draw command definitions and instance packing.

use glow::HasContext;

use crate::resources::Texture2D;

use super::super::camera::MAX_LOD;
use super::super::texture_array::TextureArray;

/// Instance record: 16 f32 (64 bytes), four vec4 attributes.
pub(crate) const FLOATS_PER_INSTANCE: usize = 16;
/// Size of one packed instance in bytes.
pub(crate) const INSTANCE_BYTES: usize = FLOATS_PER_INSTANCE * std::mem::size_of::<f32>();
const INSTANCE_STRIDE: i32 = INSTANCE_BYTES as i32;
pub(crate) const QUAD_VERTICES: i32 = 6;

/// A single batched draw command. `layer` is the Z sort key: use e.g.
/// background = 0, sprites = 10, effects = 20, overlay/UI = 100.
///
/// Not `Copy`/`Clone`: [`DrawCommand::ArraySprite`] owns a move-only
/// [`TextureArray`] handle.
#[derive(Debug)]
pub enum DrawCommand {
    /// Textured quad. `x, y` is the centre; `uv` is `[u, v, du, dv]`.
    Sprite {
        /// Atlas texture to sample.
        texture: Texture2D,
        /// Centre X in world units.
        x: f32,
        /// Centre Y in world units.
        y: f32,
        /// Width in world units.
        w: f32,
        /// Height in world units.
        h: f32,
        /// Rotation in radians.
        rotation: f32,
        /// Multiplied with the texture sample; tint sprites or colour solids.
        color: [f32; 4],
        /// Normalised UV rectangle `[u, v, du, dv]`.
        uv: [f32; 4],
        /// Z sort key; higher layers draw later.
        layer: i32,
    },
    /// Solid-coloured quad. `x, y` is the centre, `rotation` in radians.
    Rect {
        /// Centre X in world units.
        x: f32,
        /// Centre Y in world units.
        y: f32,
        /// Width in world units.
        w: f32,
        /// Height in world units.
        h: f32,
        /// Rotation in radians.
        rotation: f32,
        /// Fill colour.
        color: [f32; 4],
        /// Z sort key; higher layers draw later.
        layer: i32,
    },
    /// Solid-coloured circle. `x, y` is the centre.
    Circle {
        /// Centre X in world units.
        x: f32,
        /// Centre Y in world units.
        y: f32,
        /// Circle radius in world units.
        radius: f32,
        /// Fill colour.
        color: [f32; 4],
        /// Z sort key; higher layers draw later.
        layer: i32,
    },
    /// Solid-coloured line segment with the given thickness.
    Line {
        /// Start X in world units.
        x1: f32,
        /// Start Y in world units.
        y1: f32,
        /// End X in world units.
        x2: f32,
        /// End Y in world units.
        y2: f32,
        /// Line thickness in world units.
        thickness: f32,
        /// Line colour.
        color: [f32; 4],
        /// Z sort key; higher layers draw later.
        layer: i32,
    },
    /// Textured quad sampled from one layer of a [`TextureArray`].
    ///
    /// Additive to the single-atlas path: [`DrawCommand::Sprite`] keeps taking
    /// a plain [`Texture2D`], while this variant selects `layer_index` inside a
    /// `GL_TEXTURE_2D_ARRAY`. `x, y` is the centre and `uv` is
    /// `[u, v, du, dv]` inside that layer.
    ArraySprite {
        /// Texture array to sample.
        texture: TextureArray,
        /// Layer inside the array.
        layer_index: u32,
        /// Centre X in world units.
        x: f32,
        /// Centre Y in world units.
        y: f32,
        /// Width in world units.
        w: f32,
        /// Height in world units.
        h: f32,
        /// Rotation in radians.
        rotation: f32,
        /// Multiplied with the texture sample.
        color: [f32; 4],
        /// Normalised UV rectangle inside the layer.
        uv: [f32; 4],
        /// Z sort key; higher layers draw later.
        layer: i32,
    },
}

impl DrawCommand {
    /// The layer/Z key of this command.
    pub fn layer(&self) -> i32 {
        match self {
            DrawCommand::Sprite { layer, .. }
            | DrawCommand::Rect { layer, .. }
            | DrawCommand::Circle { layer, .. }
            | DrawCommand::Line { layer, .. }
            | DrawCommand::ArraySprite { layer, .. } => *layer,
        }
    }

    /// Whether a command tagged with `detail` is worth submitting at `lod`.
    ///
    /// `detail` counts fineness: 0 is essential geometry (silhouettes, terrain),
    /// 1 is medium detail and 2 is the finest. Higher [`Camera2D::lod`] values
    /// mean the camera is zoomed further out, so the finest detail is dropped
    /// first: a level is drawn when `lod + detail <= MAX_LOD`.
    ///
    /// This is only a convention; callers tag their own optional detail and
    /// skip submitting a command when this returns `false`.
    ///
    /// [`Camera2D::lod`]: crate::renderer::Camera2D::lod
    pub fn visible_at_lod(lod: u8, detail: u8) -> bool {
        lod.saturating_add(detail) <= MAX_LOD
    }
}

/// One slice of a texture array: the array handle plus the layer to sample.
///
/// Not `Copy`/`Clone`: it owns the move-only [`TextureArray`] handle.
#[derive(Debug, Eq, PartialEq)]
pub(crate) struct ArraySlice {
    pub(crate) texture: TextureArray,
    pub(crate) layer: u32,
}

pub(crate) struct Instance {
    pub(super) data: [f32; FLOATS_PER_INSTANCE],
    pub(super) layer: i32,
    /// Generational handle kept so the raw GL texture can be resolved at draw
    /// time (and validated by `resources`). Unused (default) for array slices.
    pub(super) texture: Texture2D,
    /// Set when this instance samples a texture array instead of `texture`.
    pub(super) array: Option<ArraySlice>,
    /// Stable numeric key used for grouping/sorting.
    pub(super) texture_key: u64,
}

impl Instance {
    /// Whether two instances belong in the same texture run.
    pub(super) fn same_texture(&self, other: &Self) -> bool {
        self.texture_key == other.texture_key
            && self.array == other.array
            && self.texture == other.texture
    }
}

#[cfg(any(test, feature = "bench"))]
impl Instance {
    /// Minimal instance for batching tests and benchmarks (no GL resources).
    pub(super) fn synthetic(layer: i32, texture_key: u64) -> Self {
        Self {
            data: [0.0; FLOATS_PER_INSTANCE],
            layer,
            texture: Texture2D::default(),
            array: None,
            texture_key,
        }
    }
}

/// Packs one instance attribute record.
///
/// `rect` is `[x, y, w, h]` in world units (centre position), `uv` is
/// `[u, v, du, dv]`, `shape` selects the quad/circle/line shader path and
/// `layer` is the Z sort key.
pub(super) fn pack(
    rect: [f32; 4],
    uv: [f32; 4],
    color: [f32; 4],
    rotation: f32,
    shape: f32,
    layer: i32,
) -> [f32; FLOATS_PER_INSTANCE] {
    let [x, y, w, h] = rect;
    [
        x,
        y,
        w,
        h, //
        uv[0],
        uv[1],
        uv[2],
        uv[3], //
        color[0],
        color[1],
        color[2],
        color[3], //
        rotation,
        shape,
        layer as f32,
        0.0,
    ]
}

/// One-time VAO setup for the instanced attributes: enable each attribute and
/// set its divisor to 1. Divisor and enable state live in the VAO, so this only
/// needs to run once per VAO, not once per batch.
pub(crate) unsafe fn configure_instance_attributes(gl: &glow::Context) {
    // SAFETY: caller guarantees a current GL context and a bound VAO.
    unsafe {
        for index in 1..=4 {
            gl.enable_vertex_attrib_array(index);
            gl.vertex_attrib_divisor(index, 1);
        }
    }
}

/// Point the instance attributes at the batch starting at `base_offset`.
///
/// # GL 3.3 limitation
///
/// `glDrawArraysInstanced` has no base-instance argument in GL 3.3, so each
/// disjoint batch must re-point the four instance attributes at its slice of
/// the shared instance buffer. Only the four `vertexAttribPointer` calls are
/// repeated: enable state and divisors are configured once in
/// [`configure_instance_attributes`]. A GL 4.2+ build could instead use
/// `glDrawArraysInstancedBaseInstance` and avoid this entirely.
pub(crate) unsafe fn set_instance_pointers(gl: &glow::Context, base_offset: i32) {
    // SAFETY: caller guarantees a current GL context and valid attribute indices.
    unsafe {
        for (index, offset) in [(1, 0i32), (2, 16), (3, 32), (4, 48)] {
            gl.vertex_attrib_pointer_f32(
                index,
                4,
                glow::FLOAT,
                false,
                INSTANCE_STRIDE,
                base_offset + offset,
            );
        }
    }
}
