#version 330 core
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
