#version 460
#extension GL_GOOGLE_include_directive : require
#include "common.glsl"

layout(location = 0) in vec2 v_uv;
layout(location = 1) flat in vec4 v_color;
layout(set = 0, binding = 6) uniform sampler2DArray tex;
layout(location = 0) out vec4 o_color;

void main() {
    vec2 d = v_uv - 0.5;
    float soft = clamp(1.0 - dot(d, d) * 4.0, 0.0, 1.0);
    float a = texture(tex, vec3(v_uv, v_color.a)).a * soft * 0.22;
    o_color = vec4(v_color.rgb * a, a);  // blended as colour + what was there * (1 - a)
}
