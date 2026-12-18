#version 450
// One triangle over the viewport, one eye's half of the lent buffer; uv runs 0..1 from the
// top left. Rebuild: glslangValidator -V blend.vert -o blend.vert.spv
layout(location = 0) out vec2 uv;

void main() {
    vec2 p = vec2((gl_VertexIndex << 1) & 2, gl_VertexIndex & 2);
    uv = p;
    gl_Position = vec4(p * 2.0 - 1.0, 0.0, 1.0);
}
