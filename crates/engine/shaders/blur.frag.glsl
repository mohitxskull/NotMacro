#version 330 core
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
