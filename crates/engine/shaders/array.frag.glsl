#version 330 core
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
        // `smoothstep` needs edge0 < edge1; fade from the rim inward.
        float edge = 1.0 - smoothstep(0.46, 0.5, d);
        out_color = vec4(v_color.rgb, v_color.a * edge);
        return;
    }
    out_color = texture(u_texture, vec3(v_uv, float(v_layer))) * v_color;
}
