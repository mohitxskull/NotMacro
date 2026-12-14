#version 330 core
layout(location = 0) in vec2 a_corner;

uniform mat4 u_view_proj;
uniform vec2 u_center;
uniform float u_radius;

out vec2 v_local;

void main() {
    v_local = a_corner * u_radius;
    vec2 world = u_center + v_local;
    gl_Position = u_view_proj * vec4(world, 0.0, 1.0);
}
