#version 330 core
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
