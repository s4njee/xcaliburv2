#version 440

layout(location = 0) out vec2 v_uv;

layout(std140, binding = 0) uniform buf {
    mat4 mvp;     // QRhi's clip-space correction for the backend
    vec4 rect;    // the video's rectangle in NDC: x0, y0, x1, y1 (y up)
    vec4 params;  // x: BT.709 (else BT.601), y: full range (else limited)
};

void main()
{
    // A triangle strip of four corners, without a vertex buffer.
    vec2 c = vec2(float(gl_VertexIndex & 1), float((gl_VertexIndex >> 1) & 1));
    v_uv = vec2(c.x, 1.0 - c.y);
    gl_Position = mvp * vec4(mix(rect.x, rect.z, c.x), mix(rect.y, rect.w, c.y), 0.0, 1.0);
}
