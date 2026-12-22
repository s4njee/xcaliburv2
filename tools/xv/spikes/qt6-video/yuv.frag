#version 440

layout(location = 0) in vec2 v_uv;
layout(location = 0) out vec4 fragColor;

layout(std140, binding = 0) uniform buf {
    mat4 mvp;
    vec4 rect;
    vec4 params;
};
layout(binding = 1) uniform sampler2D tex_y;
layout(binding = 2) uniform sampler2D tex_uv;

void main()
{
    float y = texture(tex_y, v_uv).r;
    vec2 uv = texture(tex_uv, v_uv).rg;
    if (params.y < 0.5) {
        y = (y - 16.0 / 255.0) * (255.0 / 219.0);
        uv = (uv - 128.0 / 255.0) * (255.0 / 224.0);
    } else {
        uv = uv - 128.0 / 255.0;
    }
    vec3 rgb;
    if (params.x > 0.5)
        rgb = vec3(y + 1.5748 * uv.y, y - 0.1873 * uv.x - 0.4681 * uv.y, y + 1.8556 * uv.x);
    else
        rgb = vec3(y + 1.402 * uv.y, y - 0.344136 * uv.x - 0.714136 * uv.y, y + 1.772 * uv.x);
    fragColor = vec4(clamp(rgb, 0.0, 1.0), 1.0);
}
