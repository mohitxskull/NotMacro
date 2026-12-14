#version 330 core
in vec2 v_uv;

out vec4 out_color;

uniform sampler2D u_scene;
uniform sampler2D u_light;

void main() {
    vec4 scene = texture(u_scene, v_uv);
    vec3 light = texture(u_light, v_uv).rgb;
    out_color = vec4(scene.rgb * light, scene.a);
}
