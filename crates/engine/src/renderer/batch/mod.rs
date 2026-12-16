//! Draw commands, instance packing and the batching/draw path.

mod instance;
mod sort;

#[cfg(test)]
mod tests;

pub(crate) use instance::ArraySlice;
pub use instance::DrawCommand;

pub(super) use instance::{
    configure_instance_attributes, set_instance_pointers, Instance, FLOATS_PER_INSTANCE,
    INSTANCE_BYTES, QUAD_VERTICES,
};
#[cfg(feature = "bench")]
pub use sort::bench_rebuild;
pub(super) use sort::Batcher;

use instance::pack;

use glow::HasContext;

use crate::resources::{Resources, Texture2D};

use super::Renderer;

impl Renderer {
    /// Queue a draw command. Commands are batched on [`Renderer::flush`].
    pub fn submit(&mut self, cmd: DrawCommand) {
        let white_key = self.white_texture.as_u64();
        let instance = match cmd {
            DrawCommand::Sprite {
                texture,
                x,
                y,
                w,
                h,
                rotation,
                color,
                uv,
                layer,
            } => Instance {
                data: pack([x, y, w, h], uv, color, rotation, 0.0, layer),
                layer,
                texture_key: texture.as_u64(),
                texture,
                array: None,
            },
            DrawCommand::Rect {
                x,
                y,
                w,
                h,
                rotation,
                color,
                layer,
            } => Instance {
                data: pack([x, y, w, h], [0.0; 4], color, rotation, 1.0, layer),
                layer,
                texture_key: white_key,
                texture: self.white_texture,
                array: None,
            },
            DrawCommand::Circle {
                x,
                y,
                radius,
                color,
                layer,
            } => Instance {
                data: pack(
                    [x, y, radius * 2.0, radius * 2.0],
                    [0.0, 0.0, 1.0, 1.0],
                    color,
                    0.0,
                    2.0,
                    layer,
                ),
                layer,
                texture_key: white_key,
                texture: self.white_texture,
                array: None,
            },
            DrawCommand::Line {
                x1,
                y1,
                x2,
                y2,
                thickness,
                color,
                layer,
            } => {
                let dx = x2 - x1;
                let dy = y2 - y1;
                let length = dx.hypot(dy);
                let rotation = dy.atan2(dx);
                Instance {
                    data: pack(
                        [(x1 + x2) * 0.5, (y1 + y2) * 0.5, length, thickness],
                        [0.0; 4],
                        color,
                        rotation,
                        1.0,
                        layer,
                    ),
                    layer,
                    texture_key: white_key,
                    texture: self.white_texture,
                    array: None,
                }
            }
            DrawCommand::ArraySprite {
                texture,
                layer_index,
                x,
                y,
                w,
                h,
                rotation,
                color,
                uv,
                layer,
            } => {
                let mut data = pack([x, y, w, h], uv, color, rotation, 0.0, layer);
                // `i_meta.w` carries the texture-array layer to the fragment
                // shader; ordinary sprites leave it at 0.
                data[15] = layer_index as f32;
                let texture_key = texture.sort_key(layer_index);
                Instance {
                    data,
                    layer,
                    texture: Texture2D::default(),
                    array: Some(ArraySlice {
                        texture,
                        layer: layer_index,
                    }),
                    texture_key,
                }
            }
        };
        self.instances.push(instance);
    }

    /// Upload and draw all queued commands, then clear the queue.
    ///
    /// Commands are bucketed by `layer` (counting sort) and then stably sorted
    /// by texture inside each layer, so equal-texture runs collapse into a
    /// single instanced draw call. `layer` is the only ordering key across
    /// different textures: overlapping transparent content must use distinct
    /// layers (see the `sort` module). The number of produced runs is
    /// available from [`Renderer::last_batch_count`] after the call.
    pub fn flush(&mut self, gl: &glow::Context, resources: &Resources) {
        if self.instances.is_empty() {
            self.batcher.clear();
            return;
        }

        self.batcher.rebuild(&self.instances);

        // Pack instances in draw order directly into the reused upload buffer.
        // One `extend` per instance (instead of one per float) keeps the
        // capacity check out of the inner loop, and there is no intermediate
        // `Vec<f32>` copy of the whole frame.
        self.packed_bytes.clear();
        self.packed_bytes
            .reserve(self.instances.len() * INSTANCE_BYTES);
        for &index in self.batcher.order() {
            extend_instance_bytes(&mut self.packed_bytes, &self.instances[index as usize].data);
        }

        let gl_program = match resources.get_program(self.program) {
            Some(p) => p,
            None => {
                self.batcher.clear();
                self.instances.clear();
                return;
            }
        };
        let gl_array_program = resources.get_program(self.array_program);

        unsafe {
            let view_proj = self
                .camera
                .view_projection(self.viewport.0, self.viewport.1);
            let view_proj = view_proj.to_cols_array();

            gl.use_program(Some(gl_program));
            gl.uniform_matrix_4_f32_slice(self.u_view_proj.as_ref(), false, &view_proj);
            gl.uniform_1_i32(self.u_texture.as_ref(), 0);

            if let Some(array_program) = gl_array_program {
                gl.use_program(Some(array_program));
                gl.uniform_matrix_4_f32_slice(self.u_array_view_proj.as_ref(), false, &view_proj);
                gl.uniform_1_i32(self.u_array_texture.as_ref(), 0);
            }
            gl.active_texture(glow::TEXTURE0);

            gl.bind_vertex_array(Some(self.vao));
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(self.instance_vbo));

            let needed_bytes = self.packed_bytes.len();
            if needed_bytes > self.instance_capacity * INSTANCE_BYTES {
                let needed = needed_bytes.div_ceil(INSTANCE_BYTES);
                // Hysteresis: grow to at least double so a slowly rising
                // instance count does not reallocate every frame.
                self.instance_capacity = needed.max(self.instance_capacity * 2);
            }
            // Orphan the previous storage every frame: the driver hands back a
            // fresh block instead of waiting for the GPU to finish reading the
            // one uploaded last frame, avoiding a stall in `buffer_sub_data`.
            // The size only changes when the capacity grew above.
            gl.buffer_data_size(
                glow::ARRAY_BUFFER,
                (self.instance_capacity * INSTANCE_BYTES) as i32,
                glow::DYNAMIC_DRAW,
            );
            gl.buffer_sub_data_u8_slice(glow::ARRAY_BUFFER, 0, &self.packed_bytes);

            // Re-point the instance attributes at each batch's slice of the
            // buffer. `draw_arrays_instanced` has no base-instance argument in
            // GL 3.3, so this is the portable way to draw disjoint groups. Only
            // the four pointer calls repeat per batch; enable state and
            // divisors were configured once when the VAO was created.
            let mut current_program: Option<glow::Program> = None;
            for batch in self.batcher.batches() {
                let base_offset =
                    (batch.start * FLOATS_PER_INSTANCE * std::mem::size_of::<f32>()) as i32;
                set_instance_pointers(gl, base_offset);

                match batch.array {
                    Some(slice) => {
                        let Some(array_program) = gl_array_program else {
                            continue;
                        };
                        if current_program != Some(array_program) {
                            gl.use_program(Some(array_program));
                            current_program = Some(array_program);
                        }
                        gl.bind_texture(glow::TEXTURE_2D_ARRAY, Some(slice.texture));
                        gl.draw_arrays_instanced(
                            glow::TRIANGLES,
                            0,
                            QUAD_VERTICES,
                            batch.count as i32,
                        );
                        gl.bind_texture(glow::TEXTURE_2D_ARRAY, None);
                    }
                    None => {
                        // A released texture would draw black; skip instead.
                        let Some(texture) = resources.get_texture(batch.texture) else {
                            continue;
                        };
                        if current_program != Some(gl_program) {
                            gl.use_program(Some(gl_program));
                            current_program = Some(gl_program);
                        }
                        gl.bind_texture(glow::TEXTURE_2D, Some(texture));
                        gl.draw_arrays_instanced(
                            glow::TRIANGLES,
                            0,
                            QUAD_VERTICES,
                            batch.count as i32,
                        );
                    }
                }
            }

            gl.bind_texture(glow::TEXTURE_2D, None);
            gl.bind_texture(glow::TEXTURE_2D_ARRAY, None);
            gl.bind_vertex_array(None);
            gl.bind_buffer(glow::ARRAY_BUFFER, None);
        }

        self.instances.clear();
    }

    /// Number of instanced draw calls produced by the last [`Renderer::flush`].
    pub fn last_batch_count(&self) -> usize {
        self.batcher.batches().len()
    }
}

impl Batcher {
    /// Drop the produced order and batches while keeping their capacity.
    ///
    /// Re-exposes [`Batcher::rebuild`]'s companion `clear` to the rest of the
    /// renderer module (the method itself is private to `batch`).
    pub(super) fn discard(&mut self) {
        self.clear();
    }
}

/// Appends the native-endian byte representation of `slice` to `out`.
///
/// Safe replacement for the old pointer-cast helper: `f32::to_ne_bytes`
/// preserves the exact bit pattern, so the uploaded buffer layout is identical.
pub(super) fn extend_f32_bytes(out: &mut Vec<u8>, slice: &[f32]) {
    out.reserve(std::mem::size_of_val(slice));
    for value in slice {
        out.extend_from_slice(&value.to_ne_bytes());
    }
}

/// Appends one packed instance to `out` with a single capacity check.
///
/// The floats are still converted one at a time (`f32::to_ne_bytes` is the
/// safe, bit-exact equivalent of the old pointer cast), but they are staged in
/// a fixed-size stack buffer so the `Vec` only grows once per instance instead
/// of once per float.
fn extend_instance_bytes(out: &mut Vec<u8>, data: &[f32; FLOATS_PER_INSTANCE]) {
    let mut bytes = [0u8; INSTANCE_BYTES];
    for (chunk, value) in bytes.chunks_exact_mut(std::mem::size_of::<f32>()).zip(data) {
        chunk.copy_from_slice(&value.to_ne_bytes());
    }
    out.extend_from_slice(&bytes);
}
