#version 330 core
in vec2 uv;
uniform sampler2D surface;
uniform vec2 texel;
uniform float radius;
uniform float sample_step;
out vec4 pixel;

vec4 with_outline(vec2 at) {
    vec4 center = texture(surface, at);
    if (center.a >= 1.0) return center;
    vec3 color_sum = center.rgb;
    float weight = center.a;
    float coverage = center.a;
    for (int sample_index = 0; sample_index < 16; sample_index++) {
        float angle = float(sample_index) * 0.3926990817;
        vec2 direction = vec2(cos(angle), sin(angle));
        vec4 neighbor = texture(surface, at + direction * (texel * radius));
        color_sum += neighbor.rgb;
        weight += neighbor.a;
        coverage = max(coverage, neighbor.a);
    }
    if (weight == 0.0) return center;
    float alpha = (1.0 - center.a) * coverage;
    return center + vec4((0.76 * alpha / weight) * color_sum, alpha);
}

void main() {
    if (radius <= 0.0) {
        pixel = texture(surface, uv);
    } else if (sample_step == 0.0) {
        pixel = with_outline(uv);
    } else {
        pixel = 0.25 * (with_outline(uv + vec2(-1, -1) * sample_step)
                      + with_outline(uv + vec2( 1, -1) * sample_step)
                      + with_outline(uv + vec2(-1,  1) * sample_step)
                      + with_outline(uv + vec2( 1,  1) * sample_step));
    }
}
