#version 330 core
in vec2 v_local;

out vec4 out_color;

uniform vec3 u_color;
uniform float u_radius;
uniform float u_intensity;

void main() {
    float distance = length(v_local);
    float x = clamp(distance / max(u_radius, 1e-4), 0.0, 1.0);
    float falloff = (1.0 - x) * (1.0 - x);
    float amount = falloff * max(u_intensity, 0.0);
    out_color = vec4(u_color * amount, amount);
}
