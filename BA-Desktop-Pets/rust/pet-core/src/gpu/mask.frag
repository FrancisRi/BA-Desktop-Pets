#version 330 core
uniform sampler2D resolved;
uniform int width;
layout(location=0) out uvec2 masks;

void main() {
    ivec2 start = ivec2(int(gl_FragCoord.x) * 32, int(gl_FragCoord.y));
    uvec2 bits = uvec2(0);
    for (int i = 0; i < 32 && start.x + i < width; ++i) {
        float a = texelFetch(resolved, start + ivec2(i, 0), 0).a;
        uint bit = 1u << uint(i);
        if (a > 0.0) bits.x |= bit;
        if (a > 15.5 / 255.0) bits.y |= bit;
    }
    masks = bits;
}
