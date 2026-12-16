//! Bloom mip render targets and their allocation.

use crate::error::EngineError;
use crate::resources::{FilterMode, RenderTarget, Resources};

use super::super::shaders::level_size;

/// Number of bloom mip levels: each level is one resolution step below the
/// previous one (half, quarter, ... of the scene target).
pub const BLOOM_LEVELS: usize = 2;

/// One bloom mip: the bright-pass target plus the two blur ping-pong targets.
pub(super) struct BloomLevel {
    pub(super) bright: RenderTarget,
    pub(super) ping: RenderTarget,
    pub(super) pong: RenderTarget,
    pub(super) width: u32,
    pub(super) height: u32,
}

impl BloomLevel {
    /// Schedule every target of this level for deletion.
    ///
    /// Takes `&self` so a failed constructor can release a list it still owns.
    pub(super) fn release(&self, resources: &mut Resources) {
        resources.remove_render_target(self.bright);
        resources.remove_render_target(self.ping);
        resources.remove_render_target(self.pong);
    }
}

/// Create the three targets of one bloom level, rolling back on failure.
pub(super) fn create_level(
    gl: &glow::Context,
    resources: &mut Resources,
    width: u32,
    height: u32,
) -> Result<BloomLevel, EngineError> {
    let bright = resources.create_render_target(gl, width, height, FilterMode::Linear)?;
    let ping = match resources.create_render_target(gl, width, height, FilterMode::Linear) {
        Ok(target) => target,
        Err(error) => {
            resources.remove_render_target(bright);
            return Err(error);
        }
    };
    let pong = match resources.create_render_target(gl, width, height, FilterMode::Linear) {
        Ok(target) => target,
        Err(error) => {
            resources.remove_render_target(ping);
            resources.remove_render_target(bright);
            return Err(error);
        }
    };
    Ok(BloomLevel {
        bright,
        ping,
        pong,
        width,
        height,
    })
}

/// Allocate the scene target and every bloom level, rolling back on failure.
pub(super) fn allocate_targets(
    gl: &glow::Context,
    resources: &mut Resources,
    width: u32,
    height: u32,
) -> Result<(RenderTarget, Vec<BloomLevel>), EngineError> {
    let scene = resources.create_render_target(gl, width, height, FilterMode::Linear)?;
    let mut levels = Vec::with_capacity(BLOOM_LEVELS);
    for index in 0..BLOOM_LEVELS {
        let (level_w, level_h) = level_size(width, height, index);
        match create_level(gl, resources, level_w, level_h) {
            Ok(level) => levels.push(level),
            Err(error) => {
                for level in levels.drain(..) {
                    level.release(resources);
                }
                resources.remove_render_target(scene);
                return Err(error);
            }
        }
    }
    Ok((scene, levels))
}
