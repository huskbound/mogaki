#version 460
// Halves the picture, keeping only the bright part on the first step.
layout(set = 1, binding = 0) uniform sampler2D source;
layout(push_constant) uniform Push { uint first; } P;
layout(location = 0) out vec4 o_color;

void main() {
    vec2 texel = 1.0 / vec2(textureSize(source, 0));
    vec2 uv = gl_FragCoord.xy * 2.0 * texel;
    vec3 c = texture(source, uv).rgb * 0.5;
    c += texture(source, uv + texel * vec2(-1.0, -1.0)).rgb * 0.125;
    c += texture(source, uv + texel * vec2(1.0, -1.0)).rgb * 0.125;
    c += texture(source, uv + texel * vec2(-1.0, 1.0)).rgb * 0.125;
    c += texture(source, uv + texel * vec2(1.0, 1.0)).rgb * 0.125;
    if (P.first == 1u) c = max(c - 1.0, 0.0);
    o_color = vec4(c, 1.0);
}
