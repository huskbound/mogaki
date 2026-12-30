#version 460
#extension GL_GOOGLE_include_directive : require
// Smoke: many see-through squares that face the camera and overlap each other.
#include "common.glsl"

layout(location = 0) out vec2 v_uv;
layout(location = 1) flat out vec4 v_color;  // rgb colour, a texture layer

void main() {
    uint i = uint(gl_InstanceIndex);
    uint h = hash(i ^ F.seed ^ 0x3c6ef372u);
    vec2 home = (vec2(unit(h), unit(hash(h))) - 0.5) * AREA * 0.9;
    float age = fract(F.time * (0.05 + 0.1 * unit(hash(h + 1u))) + unit(hash(h + 2u)));
    vec2 xz = home + age * 6.0 * vec2(unit(hash(h + 3u)) - 0.5, unit(hash(h + 4u)) - 0.5);
    vec3 centre = vec3(xz.x, ground(home, F.seed) + 0.5 + age * 14.0, xz.y);
    float size = (0.8 + 3.2 * unit(hash(h + 5u))) * (0.4 + age);
    vec2 corner = vec2(gl_VertexIndex == 1 || gl_VertexIndex == 2 || gl_VertexIndex == 4 ? 1.0 : 0.0,
                       gl_VertexIndex == 2 || gl_VertexIndex == 4 || gl_VertexIndex == 5 ? 1.0 : 0.0);
    vec3 world = centre + ((corner.x - 0.5) * F.camera_right.xyz + (corner.y - 0.5) * F.camera_up.xyz) * size;
    v_uv = corner;
    v_color = vec4(0.5 + 0.5 * vec3(unit(hash(h + 6u)), unit(hash(h + 7u)), unit(hash(h + 8u))), float(h % uint(TEX_LAYERS)));
    v_color.rgb *= 1.0 - age;
    gl_Position = F.view_proj * vec4(world, 1.0);
}
