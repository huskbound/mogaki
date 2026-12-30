#version 460
#extension GL_GOOGLE_include_directive : require
// Rocks and ground, for the shadow map and for the camera. A rock is a sphere pushed in and out by noise;
// a ground patch is a flat grid lifted to the ground's height.
#include "common.glsl"

layout(location = 0) in vec3 in_pos;  // rock: a point on the unit sphere. patch: (x, 0, z) in 0..1
layout(set = 0, binding = 1, std430) readonly buffer Instances { Instance inst[]; };
layout(push_constant) uniform Push { uint view; } P;  // 0: from the sun, 1: from the camera

layout(location = 0) out vec3 v_world;
layout(location = 1) out vec3 v_local;
layout(location = 2) flat out uint v_id;

void main() {
    Instance I = inst[gl_InstanceIndex];
    vec3 world;
    if (I.params.x < 0.5) {
        uint shape = uint(I.params.w);
        float bump = noise(in_pos.xy * 3.0 + in_pos.z, shape) + 0.5 * noise(in_pos.yz * 7.0 - in_pos.x, shape + 1u);
        vec3 local = in_pos * (0.7 + 0.4 * bump);
        world = I.pos_scale.xyz + I.pos_scale.w * rotate(I.rot, local);
    } else {
        vec2 xz = I.pos_scale.xz + in_pos.xz * I.pos_scale.w;
        world = vec3(xz.x, ground(xz, F.seed), xz.y);
    }
    v_world = world;
    v_local = in_pos;
    v_id = uint(gl_InstanceIndex);
    gl_Position = (P.view == 0u ? F.light_view_proj : F.view_proj) * vec4(world, 1.0);
}
