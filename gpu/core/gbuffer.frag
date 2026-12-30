#version 460
#extension GL_GOOGLE_include_directive : require
// Fills the three targets the lighting works from: colour, surface direction, and which triangle of which object.
#include "common.glsl"

layout(location = 0) in vec3 v_world;
layout(location = 1) in vec3 v_local;
layout(location = 2) flat in uint v_id;

layout(set = 0, binding = 1, std430) readonly buffer Instances { Instance inst[]; };
layout(set = 0, binding = 6) uniform sampler2DArray tex;  // noise textures with mip levels, filtered at 16x
layout(set = 0, binding = 7) uniform sampler2DArray bc;   // block-compressed detail

layout(location = 0) out vec4 o_albedo;  // rgb colour, a roughness
layout(location = 1) out vec4 o_normal;
layout(location = 2) out uint o_id;      // object number and triangle number

void main() {
    Instance I = inst[v_id];
    vec3 n = normalize(cross(dFdx(v_world), dFdy(v_world)));
    if (dot(n, F.camera_pos.xyz - v_world) < 0.0) n = -n;

    // The texture is laid on from three sides and blended by the surface direction.
    vec3 w = abs(n);
    w /= w.x + w.y + w.z;
    float layer = I.params.y;
    vec3 p = v_world * 0.25;
    vec4 c = texture(tex, vec3(p.yz, layer)) * w.x + texture(tex, vec3(p.xz, layer)) * w.y + texture(tex, vec3(p.xy, layer)) * w.z;
    vec4 detail = texture(bc, vec3(p.xz * 3.0 + p.y, mod(layer, BC_LAYERS)));

    if (I.params.z > 0.0) {
        float cover = texture(tex, vec3(v_local.xy * 2.0 + v_local.z, mod(layer + 3.0, TEX_LAYERS))).a;
        if (cover < I.params.z) discard;
    }
    n = normalize(n + (c.xyz - 0.5) * 0.5);
    o_albedo = vec4(c.rgb * (0.55 + 0.45 * detail.rgb), c.a);
    o_normal = vec4(n * 0.5 + 0.5, 1.0);
    o_id = (v_id << 13) | (uint(gl_PrimitiveID) & 0x1fffu);
}
