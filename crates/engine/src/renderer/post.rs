//! Engine-generic multi-pass post-processing chain.
//!
//! Scene geometry is drawn into an off-screen [`RenderTarget`] while a
//! [`PostProcess`] is active. Resolving then runs a presentation-only chain of
//! full-screen passes:
//!
//! 1. **Bright pass** – extract the part of the image above a luminance
//!    threshold, once per bloom level (half and quarter resolution).
//! 2. **Separable Gaussian blur** – a horizontal then a vertical pass per
//!    level, ping-ponging between two targets (a cheap two-level bloom).
//! 3. **Composite** – add the blurred levels back onto the scene, tone map
//!    (Reinhard with exposure), colour grade (gain, saturation, contrast),
//!    apply the vignette and finally resolve to the default framebuffer.
//!
//! The chain is purely presentational: it never feeds back into the
//! simulation, so it cannot affect determinism or the state checksum.
//!
//! Everything here is explicit state: no globals, no static mutables. The
//! `unsafe` GL calls are confined to this module's methods, whose contracts
//! (current context on the calling thread) mirror [`crate::resources`].

use glow::HasContext;

use crate::resources::{FilterMode, RenderTarget, Resources, Shader, Texture2D};

use super::batch::extend_f32_bytes;

/// Number of bloom mip levels: each level is one resolution step below the
/// previous one (half, quarter, ... of the scene target).
pub const BLOOM_LEVELS: usize = 2;

/// GLSL 330 core vertex shader: one oversized triangle covering the viewport.
pub const POST_VERTEX_SHADER_SRC: &str = r#"#version 330 core
layout(location = 0) in vec2 a_pos;

out vec2 v_uv;

void main() {
    v_uv = a_pos * 0.5 + 0.5;
    gl_Position = vec4(a_pos, 0.0, 1.0);
}
"#;

/// GLSL 330 core bright-pass fragment shader. Keeps the colour above
/// `u_threshold` (weighted by the Rec. 709 luminance) for the bloom blur.
pub const BRIGHT_PASS_FRAGMENT_SHADER_SRC: &str = r#"#version 330 core
in vec2 v_uv;

out vec4 out_color;

uniform sampler2D u_texture;
uniform float u_threshold;

void main() {
    vec3 color = texture(u_texture, v_uv).rgb;
    float luma = dot(color, vec3(0.2126, 0.7152, 0.0722));
    float contribution = max(luma - u_threshold, 0.0) / max(luma, 1e-4);
    out_color = vec4(color * contribution, 1.0);
}
"#;

/// GLSL 330 core separable Gaussian blur fragment shader. `u_direction` is
/// `(1, 0)` for the horizontal pass and `(0, 1)` for the vertical one;
/// `u_texel` is one over the target size in pixels.
pub const BLUR_FRAGMENT_SHADER_SRC: &str = r#"#version 330 core
in vec2 v_uv;

out vec4 out_color;

uniform sampler2D u_texture;
uniform vec2 u_texel;
uniform vec2 u_direction;

const float WEIGHTS[5] = float[](0.227027, 0.194595, 0.121622, 0.054054, 0.016216);

void main() {
    vec3 sum = texture(u_texture, v_uv).rgb * WEIGHTS[0];
    for (int i = 1; i < 5; i++) {
        vec2 offset = u_direction * u_texel * float(i);
        sum += texture(u_texture, v_uv + offset).rgb * WEIGHTS[i];
        sum += texture(u_texture, v_uv - offset).rgb * WEIGHTS[i];
    }
    out_color = vec4(sum, 1.0);
}
"#;

/// GLSL 330 core composite fragment shader: bloom add, Reinhard tone mapping
/// with exposure, gain/saturation/contrast grading and the vignette. The
/// trailing `u_effect` block keeps the legacy [`PostEffect`] API working as an
/// optional overlay on the final image.
pub const COMPOSITE_FRAGMENT_SHADER_SRC: &str = r#"#version 330 core
in vec2 v_uv;

out vec4 out_color;

uniform sampler2D u_scene;
uniform sampler2D u_bloom0;
uniform sampler2D u_bloom1;
uniform float u_bloom_strength;
uniform float u_exposure;
uniform vec3 u_grade;
uniform float u_saturation;
uniform float u_contrast;
uniform float u_vignette;
uniform vec2 u_screen;

uniform int u_effect;
uniform vec4 u_tint;
uniform vec3 u_palette_from;
uniform vec3 u_palette_to;
uniform float u_strength;

float luminance(vec3 color) {
    return dot(color, vec3(0.2126, 0.7152, 0.0722));
}

vec3 tone_map(vec3 color) {
    color *= u_exposure;
    return color / (vec3(1.0) + color);
}

vec3 grade(vec3 color) {
    color *= u_grade;
    float luma = luminance(color);
    color = mix(vec3(luma), color, u_saturation);
    return (color - 0.5) * u_contrast + 0.5;
}

void main() {
    vec4 scene = texture(u_scene, v_uv);
    vec3 bloom = texture(u_bloom0, v_uv).rgb * 0.6 + texture(u_bloom1, v_uv).rgb * 0.4;

    vec3 color = scene.rgb + bloom * u_bloom_strength;
    color = tone_map(color);
    color = grade(color);
    color = clamp(color, 0.0, 1.0);

    vec2 d = v_uv - vec2(0.5);
    d.x *= u_screen.x / max(u_screen.y, 1.0);
    float v = smoothstep(0.3, 0.75, length(d));
    color = mix(color, color * (1.0 - clamp(u_vignette, 0.0, 1.0)), v);

    // Legacy single-effect overlay (see `PostEffect`).
    if (u_effect == 1) {
        color *= u_tint.rgb;
    } else if (u_effect == 2) {
        color = mix(color, color * (1.0 - clamp(u_strength, 0.0, 1.0)), v);
    } else if (u_effect == 3) {
        float luma = dot(color, vec3(0.299, 0.587, 0.114));
        color = mix(u_palette_from, u_palette_to, luma);
    }

    out_color = vec4(color, scene.a);
}
"#;

/// A built-in post-processing effect.
///
/// The multi-pass chain always runs; an effect here is a legacy overlay
/// applied to the final composite. [`PostEffect::None`] applies no overlay
/// (the chain's [`PostSettings`] still drive the image).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum PostEffect {
    /// No legacy overlay; use the [`PostSettings`] chain as-is.
    #[default]
    None,
    /// Multiply the final image by an RGBA colour.
    Tint([f32; 4]),
    /// Darken towards the screen corners. `strength` is clamped to `0..=1`.
    Vignette { strength: f32 },
    /// Remap the final luminance from `from` (dark) to `to` (bright).
    PaletteSwap { from: [f32; 3], to: [f32; 3] },
}

impl PostEffect {
    /// Integer code understood by the composite shader.
    fn code(self) -> i32 {
        match self {
            PostEffect::None => 0,
            PostEffect::Tint(_) => 1,
            PostEffect::Vignette { .. } => 2,
            PostEffect::PaletteSwap { .. } => 3,
        }
    }
}

/// Tunable parameters of the post-processing chain.
///
/// All fields are clamped to a usable range by [`PostSettings::sanitized`],
/// which [`PostProcess::set_settings`] applies. The defaults are deliberately
/// gentle: a small bloom, neutral exposure/grade and a light vignette.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PostSettings {
    /// Linear exposure applied before tone mapping (`0..=8`).
    pub exposure: f32,
    /// Luminance above which pixels contribute to bloom (`0..=4`).
    pub bloom_threshold: f32,
    /// How strongly the blurred bloom is added back (`0..=4`).
    pub bloom_strength: f32,
    /// Colour saturation, `0` is greyscale, `1` is unchanged (`0..=2`).
    pub saturation: f32,
    /// Contrast around mid-grey, `1` is unchanged (`0..=2`).
    pub contrast: f32,
    /// Vignette amount, `0` is off and `1` fully darkens the corners (`0..=1`).
    pub vignette: f32,
    /// Per-channel gain applied before saturation/contrast (`0..=2` each).
    pub grade: [f32; 3],
}

impl Default for PostSettings {
    fn default() -> Self {
        Self {
            exposure: 1.0,
            bloom_threshold: 0.85,
            bloom_strength: 0.6,
            saturation: 1.0,
            contrast: 1.0,
            vignette: 0.25,
            grade: [1.0, 1.0, 1.0],
        }
    }
}

/// A finite value, or `fallback` when it is NaN/infinite.
fn finite_or(value: f32, fallback: f32) -> f32 {
    if value.is_finite() {
        value
    } else {
        fallback
    }
}

impl PostSettings {
    /// Return a copy with every field finite and clamped to its valid range.
    pub fn sanitized(self) -> Self {
        let defaults = PostSettings::default();
        Self {
            exposure: finite_or(self.exposure, defaults.exposure).clamp(0.0, 8.0),
            bloom_threshold: finite_or(self.bloom_threshold, defaults.bloom_threshold)
                .clamp(0.0, 4.0),
            bloom_strength: finite_or(self.bloom_strength, defaults.bloom_strength).clamp(0.0, 4.0),
            saturation: finite_or(self.saturation, defaults.saturation).clamp(0.0, 2.0),
            contrast: finite_or(self.contrast, defaults.contrast).clamp(0.0, 2.0),
            vignette: finite_or(self.vignette, defaults.vignette).clamp(0.0, 1.0),
            grade: [
                finite_or(self.grade[0], defaults.grade[0]).clamp(0.0, 2.0),
                finite_or(self.grade[1], defaults.grade[1]).clamp(0.0, 2.0),
                finite_or(self.grade[2], defaults.grade[2]).clamp(0.0, 2.0),
            ],
        }
    }
}

/// Rec. 709 luminance of a linear RGB colour.
pub fn luminance(rgb: [f32; 3]) -> f32 {
    rgb[0] * 0.2126 + rgb[1] * 0.7152 + rgb[2] * 0.0722
}

/// Bright-pass extraction matching the bloom shader.
pub fn bright_pass(rgb: [f32; 3], threshold: f32) -> [f32; 3] {
    let luma = luminance(rgb);
    let contribution = (luma - threshold).max(0.0) / luma.max(1e-4);
    [
        rgb[0] * contribution,
        rgb[1] * contribution,
        rgb[2] * contribution,
    ]
}

/// Reinhard tone mapping with exposure, matching the composite shader.
pub fn tone_map(rgb: [f32; 3], exposure: f32) -> [f32; 3] {
    let exposure = exposure.max(0.0);
    let mapped = |channel: f32| {
        let value = channel * exposure;
        value / (1.0 + value)
    };
    [mapped(rgb[0]), mapped(rgb[1]), mapped(rgb[2])]
}

/// Gain, saturation and contrast grading matching the composite shader.
pub fn grade_color(rgb: [f32; 3], grade: [f32; 3], saturation: f32, contrast: f32) -> [f32; 3] {
    let mut color = [rgb[0] * grade[0], rgb[1] * grade[1], rgb[2] * grade[2]];
    let luma = luminance(color);
    for channel in &mut color {
        *channel = luma + (*channel - luma) * saturation;
    }
    for channel in &mut color {
        *channel = (*channel - 0.5) * contrast + 0.5;
    }
    color
}

/// Smooth Hermite interpolation, the GLSL `smoothstep`.
fn smoothstep(edge0: f32, edge1: f32, value: f32) -> f32 {
    let span = edge1 - edge0;
    if span.abs() < f32::EPSILON {
        return if value < edge0 { 0.0 } else { 1.0 };
    }
    let t = ((value - edge0) / span).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Vignette multiplier at `uv` for a given aspect ratio and amount.
///
/// Returns `1.0` in the centre and down to `1.0 - amount` in the corners.
pub fn vignette_factor(uv: [f32; 2], aspect: f32, amount: f32) -> f32 {
    let mut dx = uv[0] - 0.5;
    let dy = uv[1] - 0.5;
    dx *= aspect.max(1e-4);
    let distance = (dx * dx + dy * dy).sqrt();
    let falloff = smoothstep(0.3, 0.75, distance);
    1.0 - falloff * amount.clamp(0.0, 1.0)
}

/// Size of bloom level `index` for a scene of `width` x `height`.
fn level_size(width: u32, height: u32, index: usize) -> (u32, u32) {
    let divisor = 1u32 << (index + 1);
    ((width / divisor).max(1), (height / divisor).max(1))
}

/// One bloom mip: the bright-pass target plus the two blur ping-pong targets.
struct BloomLevel {
    bright: RenderTarget,
    ping: RenderTarget,
    pong: RenderTarget,
    width: u32,
    height: u32,
}

impl BloomLevel {
    /// Schedule every target of this level for deletion.
    fn release(self, resources: &mut Resources) {
        resources.remove_render_target(self.bright);
        resources.remove_render_target(self.ping);
        resources.remove_render_target(self.pong);
    }
}

struct BrightProgram {
    shader: Shader,
    u_texture: Option<glow::UniformLocation>,
    u_threshold: Option<glow::UniformLocation>,
}

struct BlurProgram {
    shader: Shader,
    u_texture: Option<glow::UniformLocation>,
    u_texel: Option<glow::UniformLocation>,
    u_direction: Option<glow::UniformLocation>,
}

struct CompositeProgram {
    shader: Shader,
    u_scene: Option<glow::UniformLocation>,
    u_bloom0: Option<glow::UniformLocation>,
    u_bloom1: Option<glow::UniformLocation>,
    u_bloom_strength: Option<glow::UniformLocation>,
    u_exposure: Option<glow::UniformLocation>,
    u_grade: Option<glow::UniformLocation>,
    u_saturation: Option<glow::UniformLocation>,
    u_contrast: Option<glow::UniformLocation>,
    u_vignette: Option<glow::UniformLocation>,
    u_screen: Option<glow::UniformLocation>,
    u_effect: Option<glow::UniformLocation>,
    u_tint: Option<glow::UniformLocation>,
    u_palette_from: Option<glow::UniformLocation>,
    u_palette_to: Option<glow::UniformLocation>,
    u_strength: Option<glow::UniformLocation>,
}

/// Owns the render targets, the three chain programs and the full-screen
/// triangle shared by every pass.
pub struct PostProcess {
    scene: RenderTarget,
    scene_framebuffer: glow::Framebuffer,
    levels: Vec<BloomLevel>,
    bright: BrightProgram,
    blur: BlurProgram,
    composite: CompositeProgram,
    vao: glow::VertexArray,
    vbo: glow::Buffer,
    effect: PostEffect,
    settings: PostSettings,
    time: f32,
    width: u32,
    height: u32,
}

/// Create the bright-pass program and cache its uniform locations.
fn create_bright_program(
    gl: &glow::Context,
    resources: &mut Resources,
) -> Result<BrightProgram, String> {
    let shader =
        resources.create_program(gl, POST_VERTEX_SHADER_SRC, BRIGHT_PASS_FRAGMENT_SHADER_SRC)?;
    let program = resources
        .get_program(shader)
        .ok_or("bright program vanished right after creation")?;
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
fn create_blur_program(
    gl: &glow::Context,
    resources: &mut Resources,
) -> Result<BlurProgram, String> {
    let shader = resources.create_program(gl, POST_VERTEX_SHADER_SRC, BLUR_FRAGMENT_SHADER_SRC)?;
    let program = resources
        .get_program(shader)
        .ok_or("blur program vanished right after creation")?;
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
fn create_composite_program(
    gl: &glow::Context,
    resources: &mut Resources,
) -> Result<CompositeProgram, String> {
    let shader =
        resources.create_program(gl, POST_VERTEX_SHADER_SRC, COMPOSITE_FRAGMENT_SHADER_SRC)?;
    let program = resources
        .get_program(shader)
        .ok_or("composite program vanished right after creation")?;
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

/// Create the three targets of one bloom level, rolling back on failure.
fn create_level(
    gl: &glow::Context,
    resources: &mut Resources,
    width: u32,
    height: u32,
) -> Result<BloomLevel, String> {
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
fn allocate_targets(
    gl: &glow::Context,
    resources: &mut Resources,
    width: u32,
    height: u32,
) -> Result<(RenderTarget, Vec<BloomLevel>), String> {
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

impl PostProcess {
    /// Create the chain programs, every render target and the full-screen
    /// triangle. Zero dimensions are clamped to 1.
    pub fn new(
        gl: &glow::Context,
        resources: &mut Resources,
        width: u32,
        height: u32,
    ) -> Result<Self, String> {
        let width = width.max(1);
        let height = height.max(1);

        let bright = create_bright_program(gl, resources)?;
        let blur = match create_blur_program(gl, resources) {
            Ok(program) => program,
            Err(error) => {
                resources.remove_program(bright.shader);
                return Err(error);
            }
        };
        let composite = match create_composite_program(gl, resources) {
            Ok(program) => program,
            Err(error) => {
                resources.remove_program(bright.shader);
                resources.remove_program(blur.shader);
                return Err(error);
            }
        };

        let (scene, levels) = match allocate_targets(gl, resources, width, height) {
            Ok(targets) => targets,
            Err(error) => {
                resources.remove_program(bright.shader);
                resources.remove_program(blur.shader);
                resources.remove_program(composite.shader);
                return Err(error);
            }
        };
        let scene_framebuffer = resources
            .get_render_target(scene)
            .map(|target| target.framebuffer)
            .ok_or("scene target vanished right after creation")?;

        // Full-screen triangle: (-1,-1), (3,-1), (-1,3).
        let vertices: [f32; 6] = [-1.0, -1.0, 3.0, -1.0, -1.0, 3.0];
        let (vao, vbo) = unsafe {
            let vao = gl.create_vertex_array()?;
            gl.bind_vertex_array(Some(vao));

            let vbo = gl.create_buffer()?;
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(vbo));
            let mut vertex_bytes = Vec::new();
            extend_f32_bytes(&mut vertex_bytes, &vertices);
            gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, &vertex_bytes, glow::STATIC_DRAW);
            gl.enable_vertex_attrib_array(0);
            gl.vertex_attrib_pointer_f32(0, 2, glow::FLOAT, false, 8, 0);

            gl.bind_vertex_array(None);
            gl.bind_buffer(glow::ARRAY_BUFFER, None);
            (vao, vbo)
        };

        Ok(Self {
            scene,
            scene_framebuffer,
            levels,
            bright,
            blur,
            composite,
            vao,
            vbo,
            effect: PostEffect::None,
            settings: PostSettings::default(),
            time: 0.0,
            width,
            height,
        })
    }

    /// Reallocate every render target to `width` x `height` pixels.
    ///
    /// No-op when the size is unchanged. Allocation is attempted in full
    /// before the old targets are released, so a failure keeps the previous
    /// (still usable) chain alive.
    pub fn resize(
        &mut self,
        gl: &glow::Context,
        resources: &mut Resources,
        width: u32,
        height: u32,
    ) {
        let width = width.max(1);
        let height = height.max(1);
        if (width, height) == (self.width, self.height) {
            return;
        }

        let Ok((scene, levels)) = allocate_targets(gl, resources, width, height) else {
            return;
        };
        let Some(scene_framebuffer) = resources
            .get_render_target(scene)
            .map(|target| target.framebuffer)
        else {
            resources.remove_render_target(scene);
            for level in levels {
                level.release(resources);
            }
            return;
        };

        resources.remove_render_target(self.scene);
        for level in self.levels.drain(..) {
            level.release(resources);
        }
        self.scene = scene;
        self.scene_framebuffer = scene_framebuffer;
        self.levels = levels;
        self.width = width;
        self.height = height;
    }

    /// Bind the off-screen scene framebuffer, set its viewport and clear it.
    /// Draw the scene between this call and [`PostProcess::end_and_apply`].
    ///
    /// The target persists between frames, so it is cleared to transparent
    /// black: uncovered pixels stay transparent and the composite blends them
    /// over whatever the default framebuffer already holds.
    pub fn begin(&mut self, gl: &glow::Context) {
        unsafe {
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.scene_framebuffer));
            gl.viewport(0, 0, self.width as i32, self.height as i32);
            gl.clear_color(0.0, 0.0, 0.0, 0.0);
            gl.clear(glow::COLOR_BUFFER_BIT);
        }
    }

    /// Run the whole chain and resolve the final image to the default
    /// framebuffer at `screen` size.
    pub fn end_and_apply(
        &mut self,
        gl: &glow::Context,
        resources: &Resources,
        screen_w: u32,
        screen_h: u32,
    ) {
        let Some(scene) = resources.get_render_target(self.scene) else {
            return;
        };
        self.end_and_apply_texture(gl, resources, scene.texture, screen_w, screen_h);
    }

    /// Like [`PostProcess::end_and_apply`], but composites `scene_texture`
    /// instead of the chain's own scene target.
    ///
    /// This lets a presentation pass (for example a light map multiply) write
    /// a modified scene to another target and still run the bloom/composite
    /// chain over it. `scene_texture` must have the same size as the chain.
    pub fn end_and_apply_texture(
        &mut self,
        gl: &glow::Context,
        resources: &Resources,
        scene_texture: Texture2D,
        screen_w: u32,
        screen_h: u32,
    ) {
        let Some(scene_texture) = resources.get_texture(scene_texture) else {
            return;
        };
        let settings = self.settings;

        for level in &self.levels {
            let Some(bright_texture) = resources
                .get_render_target(level.bright)
                .and_then(|target| resources.get_texture(target.texture))
            else {
                continue;
            };
            let Some(ping_texture) = resources
                .get_render_target(level.ping)
                .and_then(|target| resources.get_texture(target.texture))
            else {
                continue;
            };

            self.run_bright(
                gl,
                resources,
                scene_texture,
                level,
                settings.bloom_threshold,
            );
            self.run_blur(gl, resources, bright_texture, level.ping, level, [1.0, 0.0]);
            self.run_blur(gl, resources, ping_texture, level.pong, level, [0.0, 1.0]);
        }

        let Some(bloom0) = self
            .levels
            .first()
            .and_then(|level| resources.get_render_target(level.pong))
            .and_then(|target| resources.get_texture(target.texture))
        else {
            return;
        };
        let Some(bloom1) = self
            .levels
            .get(1)
            .and_then(|level| resources.get_render_target(level.pong))
            .and_then(|target| resources.get_texture(target.texture))
        else {
            return;
        };

        self.run_composite(
            gl,
            resources,
            scene_texture,
            bloom0,
            bloom1,
            (screen_w.max(1), screen_h.max(1)),
        );
    }

    /// Bright-pass `source` into `level.bright`.
    fn run_bright(
        &self,
        gl: &glow::Context,
        resources: &Resources,
        source: glow::Texture,
        level: &BloomLevel,
        threshold: f32,
    ) {
        let Some(program) = resources.get_program(self.bright.shader) else {
            return;
        };
        let Some(framebuffer) = resources
            .get_render_target(level.bright)
            .map(|target| target.framebuffer)
        else {
            return;
        };
        unsafe {
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(framebuffer));
            gl.viewport(0, 0, level.width as i32, level.height as i32);
            gl.use_program(Some(program));
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, Some(source));
            gl.uniform_1_i32(self.bright.u_texture.as_ref(), 0);
            gl.uniform_1_f32(self.bright.u_threshold.as_ref(), threshold);
            self.draw_triangle(gl);
            gl.bind_texture(glow::TEXTURE_2D, None);
            gl.use_program(None);
        }
    }

    /// One separable blur pass from `source` into `destination`.
    fn run_blur(
        &self,
        gl: &glow::Context,
        resources: &Resources,
        source: glow::Texture,
        destination: RenderTarget,
        level: &BloomLevel,
        direction: [f32; 2],
    ) {
        let Some(program) = resources.get_program(self.blur.shader) else {
            return;
        };
        let Some(framebuffer) = resources
            .get_render_target(destination)
            .map(|target| target.framebuffer)
        else {
            return;
        };
        unsafe {
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(framebuffer));
            gl.viewport(0, 0, level.width as i32, level.height as i32);
            gl.use_program(Some(program));
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, Some(source));
            gl.uniform_1_i32(self.blur.u_texture.as_ref(), 0);
            gl.uniform_2_f32(
                self.blur.u_texel.as_ref(),
                1.0 / level.width as f32,
                1.0 / level.height as f32,
            );
            gl.uniform_2_f32(self.blur.u_direction.as_ref(), direction[0], direction[1]);
            self.draw_triangle(gl);
            gl.bind_texture(glow::TEXTURE_2D, None);
            gl.use_program(None);
        }
    }

    /// Composite the scene and both bloom levels to the default framebuffer.
    fn run_composite(
        &self,
        gl: &glow::Context,
        resources: &Resources,
        scene: glow::Texture,
        bloom0: glow::Texture,
        bloom1: glow::Texture,
        screen: (u32, u32),
    ) {
        let Some(program) = resources.get_program(self.composite.shader) else {
            return;
        };
        let settings = self.settings.sanitized();
        let (tint, palette_from, palette_to, strength) = match self.effect {
            PostEffect::None => ([1.0; 4], [0.0; 3], [0.0; 3], 0.0),
            PostEffect::Tint(color) => (color, [0.0; 3], [0.0; 3], 0.0),
            PostEffect::Vignette { strength } => ([1.0; 4], [0.0; 3], [0.0; 3], strength),
            PostEffect::PaletteSwap { from, to } => ([1.0; 4], from, to, 1.0),
        };

        unsafe {
            gl.bind_framebuffer(glow::FRAMEBUFFER, None);
            gl.viewport(0, 0, screen.0 as i32, screen.1 as i32);
            gl.use_program(Some(program));

            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, Some(scene));
            gl.active_texture(glow::TEXTURE1);
            gl.bind_texture(glow::TEXTURE_2D, Some(bloom0));
            gl.active_texture(glow::TEXTURE2);
            gl.bind_texture(glow::TEXTURE_2D, Some(bloom1));

            gl.uniform_1_i32(self.composite.u_scene.as_ref(), 0);
            gl.uniform_1_i32(self.composite.u_bloom0.as_ref(), 1);
            gl.uniform_1_i32(self.composite.u_bloom1.as_ref(), 2);
            gl.uniform_1_f32(
                self.composite.u_bloom_strength.as_ref(),
                settings.bloom_strength,
            );
            gl.uniform_1_f32(self.composite.u_exposure.as_ref(), settings.exposure);
            gl.uniform_3_f32(
                self.composite.u_grade.as_ref(),
                settings.grade[0],
                settings.grade[1],
                settings.grade[2],
            );
            gl.uniform_1_f32(self.composite.u_saturation.as_ref(), settings.saturation);
            gl.uniform_1_f32(self.composite.u_contrast.as_ref(), settings.contrast);
            gl.uniform_1_f32(self.composite.u_vignette.as_ref(), settings.vignette);
            gl.uniform_2_f32(
                self.composite.u_screen.as_ref(),
                screen.0 as f32,
                screen.1 as f32,
            );
            gl.uniform_1_i32(self.composite.u_effect.as_ref(), self.effect.code());
            gl.uniform_4_f32(
                self.composite.u_tint.as_ref(),
                tint[0],
                tint[1],
                tint[2],
                tint[3],
            );
            gl.uniform_3_f32(
                self.composite.u_palette_from.as_ref(),
                palette_from[0],
                palette_from[1],
                palette_from[2],
            );
            gl.uniform_3_f32(
                self.composite.u_palette_to.as_ref(),
                palette_to[0],
                palette_to[1],
                palette_to[2],
            );
            gl.uniform_1_f32(self.composite.u_strength.as_ref(), strength);

            self.draw_triangle(gl);

            gl.active_texture(glow::TEXTURE2);
            gl.bind_texture(glow::TEXTURE_2D, None);
            gl.active_texture(glow::TEXTURE1);
            gl.bind_texture(glow::TEXTURE_2D, None);
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, None);
            gl.use_program(None);
        }
    }

    /// Draw the shared full-screen triangle.
    ///
    /// # Safety
    ///
    /// A program and the full-screen VAO must be bound, and the GL context
    /// must be current on this thread.
    unsafe fn draw_triangle(&self, gl: &glow::Context) {
        unsafe {
            gl.bind_vertex_array(Some(self.vao));
            gl.draw_arrays(glow::TRIANGLES, 0, 3);
            gl.bind_vertex_array(None);
        }
    }

    /// Replace the chain parameters. Values are clamped by
    /// [`PostSettings::sanitized`].
    pub fn set_settings(&mut self, settings: PostSettings) {
        self.settings = settings.sanitized();
    }

    /// The current (already sanitized) chain parameters.
    pub fn settings(&self) -> PostSettings {
        self.settings
    }

    /// Select the legacy overlay applied on top of the composite.
    pub fn set_effect(&mut self, effect: PostEffect) {
        self.effect = effect;
    }

    /// The currently selected legacy overlay.
    pub fn effect(&self) -> PostEffect {
        self.effect
    }

    /// Supply a time value (seconds or ticks, caller's choice). Kept for API
    /// compatibility; the built-in chain is static.
    pub fn set_time(&mut self, time: f32) {
        self.time = time;
    }

    /// The last value supplied to [`PostProcess::set_time`].
    pub fn time(&self) -> f32 {
        self.time
    }

    /// Off-screen scene target size in pixels.
    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// The colour texture of the off-screen scene target, if still alive.
    pub fn texture(&self, resources: &Resources) -> Option<Texture2D> {
        resources
            .get_render_target(self.scene)
            .map(|target| target.texture)
    }

    /// Release every GPU object owned by the chain.
    ///
    /// The programs and render targets are removed from `resources`, so their
    /// deletion happens on the next [`Resources::flush_deletions`]. The GL
    /// context must be current.
    pub fn destroy(self, gl: &glow::Context, resources: &mut Resources) {
        unsafe {
            gl.delete_vertex_array(self.vao);
            gl.delete_buffer(self.vbo);
        }
        resources.remove_program(self.bright.shader);
        resources.remove_program(self.blur.shader);
        resources.remove_program(self.composite.shader);
        resources.remove_render_target(self.scene);
        for level in self.levels {
            level.release(resources);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        bright_pass, grade_color, level_size, luminance, tone_map, vignette_factor, PostEffect,
        PostSettings,
    };

    #[test]
    fn effect_codes_are_distinct() {
        let codes = [
            PostEffect::None.code(),
            PostEffect::Tint([1.0; 4]).code(),
            PostEffect::Vignette { strength: 0.5 }.code(),
            PostEffect::PaletteSwap {
                from: [0.0; 3],
                to: [1.0; 3],
            }
            .code(),
        ];
        for (i, a) in codes.iter().enumerate() {
            for b in &codes[i + 1..] {
                assert_ne!(a, b);
            }
        }
    }

    #[test]
    fn default_effect_is_none() {
        assert_eq!(PostEffect::default(), PostEffect::None);
    }

    #[test]
    fn default_settings_are_already_sanitized() {
        let defaults = PostSettings::default();
        assert_eq!(defaults.sanitized(), defaults);
    }

    #[test]
    fn sanitize_clamps_out_of_range_settings() {
        let settings = PostSettings {
            exposure: 100.0,
            bloom_threshold: -1.0,
            bloom_strength: 9.0,
            saturation: 5.0,
            contrast: -2.0,
            vignette: 2.0,
            grade: [3.0, -1.0, 1.5],
        }
        .sanitized();
        assert_eq!(settings.exposure, 8.0);
        assert_eq!(settings.bloom_threshold, 0.0);
        assert_eq!(settings.bloom_strength, 4.0);
        assert_eq!(settings.saturation, 2.0);
        assert_eq!(settings.contrast, 0.0);
        assert_eq!(settings.vignette, 1.0);
        assert_eq!(settings.grade, [2.0, 0.0, 1.5]);
    }

    #[test]
    fn sanitize_replaces_non_finite_settings() {
        let settings = PostSettings {
            exposure: f32::NAN,
            bloom_threshold: f32::INFINITY,
            grade: [f32::NEG_INFINITY, f32::NAN, 1.0],
            ..PostSettings::default()
        }
        .sanitized();
        assert!(settings.exposure.is_finite());
        assert!(settings.bloom_threshold.is_finite());
        assert!(settings.grade[0].is_finite());
        assert!(settings.grade[1].is_finite());
        assert_eq!(settings.grade[2], 1.0);
    }

    #[test]
    fn bright_pass_keeps_only_luminance_above_threshold() {
        // Below the threshold nothing survives.
        assert_eq!(bright_pass([0.2, 0.2, 0.2], 0.5), [0.0; 3]);
        // Above it, the extracted colour still has the source hue.
        let extracted = bright_pass([1.0, 0.5, 0.25], 0.4);
        assert!(extracted[0] > extracted[1]);
        assert!(extracted[1] > extracted[2]);
        assert!(extracted[0] > 0.0);
    }

    #[test]
    fn bright_pass_preserves_luminance_above_threshold() {
        let source = [0.8, 0.4, 0.2];
        let threshold = 0.2;
        let extracted = bright_pass(source, threshold);
        let expected = luminance(source) - threshold;
        assert!((luminance(extracted) - expected).abs() < 1e-5);
    }

    #[test]
    fn tone_map_is_monotonic_and_bounded() {
        let low = tone_map([0.1, 0.1, 0.1], 1.0)[0];
        let mid = tone_map([0.5, 0.5, 0.5], 1.0)[0];
        let high = tone_map([100.0, 100.0, 100.0], 1.0)[0];
        assert!(low < mid && mid < high);
        assert!(high < 1.0);
        assert_eq!(tone_map([0.0; 3], 1.0), [0.0; 3]);
    }

    #[test]
    fn tone_map_exposure_brightens() {
        let dim = tone_map([0.25; 3], 1.0)[0];
        let bright = tone_map([0.25; 3], 2.0)[0];
        assert!(bright > dim);
    }

    #[test]
    fn grade_identity_is_a_no_op() {
        let source = [0.3, 0.6, 0.9];
        let graded = grade_color(source, [1.0; 3], 1.0, 1.0);
        for channel in 0..3 {
            assert!((graded[channel] - source[channel]).abs() < 1e-6);
        }
    }

    #[test]
    fn zero_saturation_collapses_to_luminance() {
        let source = [0.8, 0.2, 0.4];
        let graded = grade_color(source, [1.0; 3], 0.0, 1.0);
        let luma = luminance(source);
        for channel in graded {
            assert!((channel - luma).abs() < 1e-6);
        }
    }

    #[test]
    fn contrast_pivots_around_mid_grey() {
        let mid = grade_color([0.5; 3], [1.0; 3], 1.0, 1.5);
        for channel in mid {
            assert!((channel - 0.5).abs() < 1e-6);
        }
        let dark = grade_color([0.25; 3], [1.0; 3], 1.0, 2.0)[0];
        assert!(dark < 0.25);
    }

    #[test]
    fn vignette_is_clear_in_the_centre_and_darkens_corners() {
        let aspect = 16.0 / 9.0;
        let centre = vignette_factor([0.5, 0.5], aspect, 1.0);
        let corner = vignette_factor([0.0, 0.0], aspect, 1.0);
        assert!((centre - 1.0).abs() < 1e-6);
        assert!(corner < centre);
        // Zero amount never darkens.
        assert_eq!(vignette_factor([0.0, 0.0], aspect, 0.0), 1.0);
    }

    #[test]
    fn bloom_levels_halve_and_clamp_to_one() {
        assert_eq!(level_size(800, 600, 0), (400, 300));
        assert_eq!(level_size(800, 600, 1), (200, 150));
        assert_eq!(level_size(1, 1, 0), (1, 1));
        assert_eq!(level_size(3, 3, 1), (1, 1));
    }
}
