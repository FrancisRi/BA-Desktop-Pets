#version 330 core
out vec2 uv;

void main() {
    vec2 vertex = vec2((gl_VertexID << 1) & 2, gl_VertexID & 2);
    gl_Position = vec4(vertex * 2.0 - 1.0, 0.0, 1.0);
    // The first row read by OpenGL is the top scanline of the Win32 DIB.
    uv = vec2(vertex.x, 1.0 - vertex.y);
}
