//! Snapshot and restore of the small slice of GL state a presentation pass
//! mutates.
//!
//! The renderer configures blending and depth once at construction, so every
//! later pass that changes state (the light map, the post chain) must put it
//! back. Capturing the prior values instead of hard-coding a "sane" default
//! keeps the passes composable: a pass restores whatever its caller had.

use std::num::NonZeroU32;

use glow::HasContext;

/// Framebuffer, viewport, clear colour and blend state captured before a pass
/// runs.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SavedGlState {
    framebuffer: Option<glow::Framebuffer>,
    viewport: [i32; 4],
    clear_color: [f32; 4],
    blend: bool,
    blend_src_rgb: u32,
    blend_dst_rgb: u32,
    blend_src_alpha: u32,
    blend_dst_alpha: u32,
}

impl SavedGlState {
    /// Read the current state. The GL context must be current.
    ///
    /// # Safety
    ///
    /// The caller guarantees a current GL context on this thread.
    pub(crate) unsafe fn capture(gl: &glow::Context) -> Self {
        unsafe {
            let framebuffer = u32::try_from(gl.get_parameter_i32(glow::FRAMEBUFFER_BINDING))
                .ok()
                .and_then(NonZeroU32::new)
                .map(glow::NativeFramebuffer);
            let mut viewport = [0i32; 4];
            gl.get_parameter_i32_slice(glow::VIEWPORT, &mut viewport);
            let mut clear_color = [0.0f32; 4];
            gl.get_parameter_f32_slice(glow::COLOR_CLEAR_VALUE, &mut clear_color);
            Self {
                framebuffer,
                viewport,
                clear_color,
                blend: gl.is_enabled(glow::BLEND),
                blend_src_rgb: gl.get_parameter_i32(glow::BLEND_SRC_RGB) as u32,
                blend_dst_rgb: gl.get_parameter_i32(glow::BLEND_DST_RGB) as u32,
                blend_src_alpha: gl.get_parameter_i32(glow::BLEND_SRC_ALPHA) as u32,
                blend_dst_alpha: gl.get_parameter_i32(glow::BLEND_DST_ALPHA) as u32,
            }
        }
    }

    /// Put back every captured value.
    ///
    /// # Safety
    ///
    /// The caller guarantees a current GL context on this thread.
    pub(crate) unsafe fn restore(&self, gl: &glow::Context) {
        unsafe {
            gl.bind_framebuffer(glow::FRAMEBUFFER, self.framebuffer);
            gl.viewport(
                self.viewport[0],
                self.viewport[1],
                self.viewport[2],
                self.viewport[3],
            );
            gl.clear_color(
                self.clear_color[0],
                self.clear_color[1],
                self.clear_color[2],
                self.clear_color[3],
            );
            self.restore_blend(gl);
        }
    }

    /// Put back only the blend enable flag and factors.
    ///
    /// Used by passes that deliberately leave their own framebuffer and
    /// viewport in place (the post chain presents to the default framebuffer).
    ///
    /// # Safety
    ///
    /// The caller guarantees a current GL context on this thread.
    pub(crate) unsafe fn restore_blend(&self, gl: &glow::Context) {
        unsafe {
            if self.blend {
                gl.enable(glow::BLEND);
                gl.blend_func_separate(
                    self.blend_src_rgb,
                    self.blend_dst_rgb,
                    self.blend_src_alpha,
                    self.blend_dst_alpha,
                );
            } else {
                gl.disable(glow::BLEND);
            }
        }
    }
}
