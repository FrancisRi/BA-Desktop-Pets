#version 330 core
in vec2 uv;
in vec4 color;
uniform sampler2D color_map;
uniform vec4 factor;
uniform int alpha_mode;
uniform float cutoff;
uniform float shade;
out vec4 pixel;

vec3 to_linear(vec3 rgb) {
    bvec3 upper = greaterThan(rgb, vec3(0.04045));
    return mix(rgb / 12.92, pow((rgb + 0.055) / 1.055, vec3(2.4)), upper);
}

vec3 to_srgb(vec3 rgb) {
    bvec3 upper = greaterThan(rgb, vec3(0.0031308));
    return mix(rgb * 12.92, 1.055 * pow(rgb, vec3(1.0 / 2.4)) - 0.055, upper);
}

void main() {
    vec4 texel = texture(color_map, uv);
    vec4 base = factor * color;
    float coverage = clamp(texel.a * base.a, 0.0, 1.0);
    if (alpha_mode == 1 && coverage < cutoff) discard;
    float alpha = alpha_mode == 2 ? coverage : 1.0;
    vec3 rgb = clamp(to_srgb(max(to_linear(texel.rgb) * base.rgb, vec3(0.0))), 0.0, 1.0);
    pixel = vec4(rgb * (alpha * shade), alpha);
}
