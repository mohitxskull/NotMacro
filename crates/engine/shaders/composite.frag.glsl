#version 330 core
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
