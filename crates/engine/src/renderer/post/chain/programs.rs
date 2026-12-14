//! The bright-pass, blur and composite GLSL programs and their uniform cache.

use glow::HasContext;

use crate::error::EngineError;
use crate::resources::{Resources, Shader};

use super::super::shaders::{
    BLUR_FRAGMENT_SHADER_SRC, BRIGHT_PASS_FRAGMENT_SHADER_SRC, COMPOSITE_FRAGMENT_SHADER_SRC,
    POST_VERTEX_SHADER_SRC,
};

pub(super) struct BrightProgram {
    pub(super) shader: Shader,
    pub(super) u_texture: Option<glow::UniformLocation>,
    pub(super) u_threshold: Option<glow::UniformLocation>,
}

pub(super) struct BlurProgram {
    pub(super) shader: Shader,
    pub(super) u_texture: Option<glow::UniformLocation>,
    pub(super) u_texel: Option<glow::UniformLocation>,
    pub(super) u_direction: Option<glow::UniformLocation>,
}

pub(super) struct CompositeProgram {
    pub(super) shader: Shader,
    pub(super) u_scene: Option<glow::UniformLocation>,
    pub(super) u_bloom0: Option<glow::UniformLocation>,
    pub(super) u_bloom1: Option<glow::UniformLocation>,
    pub(super) u_bloom_strength: Option<glow::UniformLocation>,
    pub(super) u_exposure: Option<glow::UniformLocation>,
    pub(super) u_grade: Option<glow::UniformLocation>,
    pub(super) u_saturation: Option<glow::UniformLocation>,
    pub(super) u_contrast: Option<glow::UniformLocation>,
    pub(super) u_vignette: Option<glow::UniformLocation>,
    pub(super) u_screen: Option<glow::UniformLocation>,
    pub(super) u_effect: Option<glow::UniformLocation>,
    pub(super) u_tint: Option<glow::UniformLocation>,
    pub(super) u_palette_from: Option<glow::UniformLocation>,
    pub(super) u_palette_to: Option<glow::UniformLocation>,
    pub(super) u_strength: Option<glow::UniformLocation>,
}

/// Create the bright-pass program and cache its uniform locations.
pub(super) fn create_bright_program(
    gl: &glow::Context,
    resources: &mut Resources,
) -> Result<BrightProgram, EngineError> {
    let shader =
        resources.create_program(gl, POST_VERTEX_SHADER_SRC, BRIGHT_PASS_FRAGMENT_SHADER_SRC)?;
    let program = resources
        .get_program(shader)
        .ok_or_else(|| EngineError::message("bright program vanished right after creation"))?;
    let (u_texture, u_threshold) = unsafe {
        (
            gl.get_uniform_location(program, "u_texture"),
            gl.get_uniform_location(program, "u_threshold"),
        )
    };
    Ok(BrightProgram {
        shader,
        u_texture,
        u_threshold,
    })
}

/// Create the separable blur program and cache its uniform locations.
pub(super) fn create_blur_program(
    gl: &glow::Context,
    resources: &mut Resources,
) -> Result<BlurProgram, EngineError> {
    let shader = resources.create_program(gl, POST_VERTEX_SHADER_SRC, BLUR_FRAGMENT_SHADER_SRC)?;
    let program = resources
        .get_program(shader)
        .ok_or_else(|| EngineError::message("blur program vanished right after creation"))?;
    let (u_texture, u_texel, u_direction) = unsafe {
        (
            gl.get_uniform_location(program, "u_texture"),
            gl.get_uniform_location(program, "u_texel"),
            gl.get_uniform_location(program, "u_direction"),
        )
    };
    Ok(BlurProgram {
        shader,
        u_texture,
        u_texel,
        u_direction,
    })
}

/// Create the composite program and cache its uniform locations.
pub(super) fn create_composite_program(
    gl: &glow::Context,
    resources: &mut Resources,
) -> Result<CompositeProgram, EngineError> {
    let shader =
        resources.create_program(gl, POST_VERTEX_SHADER_SRC, COMPOSITE_FRAGMENT_SHADER_SRC)?;
    let program = resources
        .get_program(shader)
        .ok_or_else(|| EngineError::message("composite program vanished right after creation"))?;
    let (
        u_scene,
        u_bloom0,
        u_bloom1,
        u_bloom_strength,
        u_exposure,
        u_grade,
        u_saturation,
        u_contrast,
        u_vignette,
        u_screen,
        u_effect,
        u_tint,
        u_palette_from,
        u_palette_to,
        u_strength,
    ) = unsafe {
        (
            gl.get_uniform_location(program, "u_scene"),
            gl.get_uniform_location(program, "u_bloom0"),
            gl.get_uniform_location(program, "u_bloom1"),
            gl.get_uniform_location(program, "u_bloom_strength"),
            gl.get_uniform_location(program, "u_exposure"),
            gl.get_uniform_location(program, "u_grade"),
            gl.get_uniform_location(program, "u_saturation"),
            gl.get_uniform_location(program, "u_contrast"),
            gl.get_uniform_location(program, "u_vignette"),
            gl.get_uniform_location(program, "u_screen"),
            gl.get_uniform_location(program, "u_effect"),
            gl.get_uniform_location(program, "u_tint"),
            gl.get_uniform_location(program, "u_palette_from"),
            gl.get_uniform_location(program, "u_palette_to"),
            gl.get_uniform_location(program, "u_strength"),
        )
    };
    Ok(CompositeProgram {
        shader,
        u_scene,
        u_bloom0,
        u_bloom1,
        u_bloom_strength,
        u_exposure,
        u_grade,
        u_saturation,
        u_contrast,
        u_vignette,
        u_screen,
        u_effect,
        u_tint,
        u_palette_from,
        u_palette_to,
        u_strength,
    })
}
