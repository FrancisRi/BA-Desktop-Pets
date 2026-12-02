#version 330 core
layout(location = 0) in vec4 clip;
layout(location = 1) in vec2 tex_coord;
layout(location = 2) in vec4 vertex_color;
out vec2 uv;
out vec4 color;

void main() {
    gl_Position = vec4(clip.xyz * clip.w, clip.w);
    uv = tex_coord;
    color = vertex_color;
}
