// Shared by every shader of the Core load. Bindings of set 0 are the same for all of them; see frame.rs.

layout(set = 0, binding = 0, std140) uniform Frame {
    mat4 view_proj;        // camera
    mat4 inv_view_proj;
    mat4 light_view_proj;  // sun, for the shadow map
    vec4 camera_pos;
    vec4 camera_right;
    vec4 camera_up;
    vec4 sun_dir;          // the direction the sunlight travels
    vec4 size;             // the part of the render targets in use: width, height, 1/width, 1/height
    vec4 full;             // the whole render targets: width, height, 1/width, 1/height
    uint seed;             // changes with every segment
    uint frame;            // counts up over the whole run
    uint rocks;            // instances this frame: first the rocks, then the ground patches
    uint patches;
    uint lights;
    uint particles;
    uint grid_mask;        // cells in the hash grid, minus one
    uint tiles_x;          // light lists: tiles across the part in use
    uint tiles_y;
    uint patches_across;   // the ground is patches_across x patches_across patches
    float time;            // scene time in seconds, from the frame number
    float shadow_used;     // the part of the shadow map in use, 0..1
    uint shade;            // how many times the lighting pass looks at each pixel
    uint rays;             // ray paths per pixel in the lighting pass, in sixteenths
    uint spare1;
    uint spare2;
} F;

const float AREA = 200.0;        // the scene is AREA x AREA metres, centred on the origin
const uint TILE = 16u;           // light-list tiles are TILE x TILE pixels
const uint TILE_LIGHTS = 64u;    // lights a tile's list can hold
const float TEX_LAYERS = 8.0;
const float BC_LAYERS = 4.0;

struct Instance {
    vec4 pos_scale;   // xyz position, w size
    vec4 rot;         // quaternion
    vec4 params;      // x: 0 rock, 1 ground patch. y: texture layer. z: alpha-test cut-off, 0 = solid. w: shape number
};

struct Light {
    vec4 pos_radius;
    vec3 color;
    uint rect;        // the screen tiles it can reach: first x, first y, last x, last y, a byte each. First x 255: none
};

// The hash that all test data is made from. Same as hash() in src/loads/mod.rs.
uint hash(uint i) {
    i *= 2654435761u;
    i ^= i >> 15;
    i *= 0x85ebca6bu;
    return i ^ (i >> 13);
}

// 0 <= result < 1
float unit(uint h) {
    return float(h >> 8) * (1.0 / 16777216.0);
}

uint lattice(ivec2 p, uint s) {
    return hash(uint(p.x) * 73856093u ^ uint(p.y) * 19349663u ^ s);
}

uint cell_hash(ivec3 c, uint s) {
    return hash(uint(c.x) * 73856093u ^ uint(c.y) * 19349663u ^ uint(c.z) * 83492791u ^ s);
}

// Smooth noise in 0..1 with one feature per unit of p.
float noise(vec2 p, uint s) {
    ivec2 i = ivec2(floor(p));
    vec2 f = fract(p);
    f = f * f * (3.0 - 2.0 * f);
    float a = unit(lattice(i, s));
    float b = unit(lattice(i + ivec2(1, 0), s));
    float c = unit(lattice(i + ivec2(0, 1), s));
    float d = unit(lattice(i + ivec2(1, 1), s));
    return mix(mix(a, b, f.x), mix(c, d, f.x), f.y);
}

// Height of the ground at a point, in metres.
float ground(vec2 xz, uint seed) {
    float h = 0.0;
    float a = 9.0;
    vec2 p = xz * 0.02;
    for (uint o = 0u; o < 4u; o++) {
        h += a * noise(p, seed + o);
        p *= 2.03;
        a *= 0.5;
    }
    return h;
}

vec3 rotate(vec4 q, vec3 v) {
    return v + 2.0 * cross(q.xyz, cross(q.xyz, v) + q.w * v);
}

// World position of a pixel of the part in use, from its depth.
vec3 world_at(vec2 pixel_centre, float depth) {
    vec2 ndc = pixel_centre * F.size.zw * 2.0 - 1.0;
    vec4 w = F.inv_view_proj * vec4(ndc, depth, 1.0);
    return w.xyz / w.w;
}
