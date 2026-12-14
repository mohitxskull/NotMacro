//! GLSL sources for the instanced 2D pipeline.

/// GLSL 330 core vertex shader. One unit quad drawn `instance_count` times.
pub const VERTEX_SHADER_SRC: &str = r#"#version 330 core
layout(location = 0) in vec2 a_corner;      // 0..1 unit quad
layout(location = 1) in vec4 i_rect;        // centre x, centre y, width, height
layout(location = 2) in vec4 i_uv;          // u, v, du, dv
layout(location = 3) in vec4 i_color;       // RGBA tint
layout(location = 4) in vec4 i_meta;        // rotation, shape, layer, array layer

uniform mat4 u_view_proj;

out vec2 v_uv;
out vec4 v_color;
flat out int v_shape;
flat out int v_layer;

void main() {
    vec2 local = (a_corner - 0.5) * i_rect.zw;
    float c = cos(i_meta.x);
    float s = sin(i_meta.x);
    vec2 rotated = vec2(c * local.x - s * local.y, s * local.x + c * local.y);
    vec2 world = i_rect.xy + rotated;
    gl_Position = u_view_proj * vec4(world, 0.0, 1.0);
    v_uv = i_uv.xy + a_corner * i_uv.zw;
    v_color = i_color;
    v_shape = int(i_meta.y + 0.5);
    // `i_meta.w` carries the texture-array layer for array sprites and is 0 for
    // ordinary 2D sprites, which the 2D fragment shader ignores.
    v_layer = int(i_meta.w + 0.5);
}
"#;

/// GLSL 330 core fragment shader. Shape 2 is a circle (alpha-masked), every
/// other shape samples the bound texture (solid shapes use a 1x1 white one).
pub const FRAGMENT_SHADER_SRC: &str = r#"#version 330 core
in vec2 v_uv;
in vec4 v_color;
flat in int v_shape;

uniform sampler2D u_texture;

out vec4 out_color;

void main() {
    if (v_shape == 2) {
        vec2 p = v_uv - vec2(0.5);
        float d = length(p);
        if (d > 0.5) discard;
        float edge = smoothstep(0.5, 0.46, d);
        out_color = vec4(v_color.rgb, v_color.a * edge);
        return;
    }
    out_color = texture(u_texture, v_uv) * v_color;
}
"#;

/// GLSL 330 core fragment shader for texture-array sprites. It shares the
/// vertex stage with [`VERTEX_SHADER_SRC`] and samples `sampler2DArray` at the
/// per-instance layer carried in `i_meta.w`.
pub const ARRAY_FRAGMENT_SHADER_SRC: &str = r#"#version 330 core
in vec2 v_uv;
in vec4 v_color;
flat in int v_shape;
flat in int v_layer;

uniform sampler2DArray u_texture;

out vec4 out_color;

void main() {
    if (v_shape == 2) {
        vec2 p = v_uv - vec2(0.5);
        float d = length(p);
        if (d > 0.5) discard;
        float edge = smoothstep(0.5, 0.46, d);
        out_color = vec4(v_color.rgb, v_color.a * edge);
        return;
    }
    out_color = texture(u_texture, vec3(v_uv, float(v_layer))) * v_color;
}
"#;
