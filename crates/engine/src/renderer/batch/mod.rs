//! Draw commands, instance packing and the batching/draw path.

mod instance;
mod sort;

#[cfg(test)]
mod tests;

pub use instance::{ArraySlice, DrawCommand};
pub use sort::{ArrayBinding, Batch};

pub(super) use instance::{
    configure_instance_attributes, set_instance_pointers, Instance, FLOATS_PER_INSTANCE,
    QUAD_VERTICES,
};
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
                data: pack(x, y, w, h, uv, color, rotation, 0.0, layer),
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
                data: pack(x, y, w, h, [0.0; 4], color, rotation, 1.0, layer),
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
                    x,
                    y,
                    radius * 2.0,
                    radius * 2.0,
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
                        (x1 + x2) * 0.5,
                        (y1 + y2) * 0.5,
                        length,
                        thickness,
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
                let mut data = pack(x, y, w, h, uv, color, rotation, 0.0, layer);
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
    /// by texture, so painter's order is correct and equal-texture runs collapse
    /// into a single instanced draw call. The produced runs are available from
    /// [`Renderer::last_batches`] after the call.
    pub fn flush(&mut self, gl: &glow::Context, resources: &Resources) {
        if self.instances.is_empty() {
            self.batcher.clear();
            return;
        }

        self.batcher.rebuild(&self.instances);

        // Pack instances in draw order into the reused CPU buffer.
        self.packed.clear();
        for &index in self.batcher.order() {
            let data = self.instances[index as usize].data;
            self.packed.extend_from_slice(&data);
        }
        self.packed_bytes.clear();
        extend_f32_bytes(&mut self.packed_bytes, &self.packed);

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

            if self.packed.len() > self.instance_capacity * FLOATS_PER_INSTANCE {
                self.instance_capacity = self.packed.len().div_ceil(FLOATS_PER_INSTANCE);
                gl.buffer_data_size(
                    glow::ARRAY_BUFFER,
                    (self.instance_capacity * FLOATS_PER_INSTANCE * std::mem::size_of::<f32>())
                        as i32,
                    glow::DYNAMIC_DRAW,
                );
            }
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
                        if current_program != Some(gl_program) {
                            gl.use_program(Some(gl_program));
                            current_program = Some(gl_program);
                        }
                        gl.bind_texture(glow::TEXTURE_2D, resources.get_texture(batch.texture));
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

    /// The instanced draw calls produced by the last [`Renderer::flush`].
    ///
    /// Each [`Batch`] covers a contiguous run of instances that share a layer
    /// and texture. The list is empty before the first flush and after a flush
    /// with nothing queued.
    pub fn last_batches(&self) -> &[Batch] {
        self.batcher.batches()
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
