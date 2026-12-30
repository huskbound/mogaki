#version 460
// Adds the next smaller picture, blurred, onto this one.
layout(set = 1, binding = 0) uniform sampler2D source;
layout(location = 0) out vec4 o_color;

void main() {
    vec2 texel = 1.0 / vec2(textureSize(source, 0));
    vec2 uv = gl_FragCoord.xy * 0.5 * texel;
    vec3 c = texture(source, uv + texel * vec2(-0.5, -0.5)).rgb;
    c += texture(source, uv + texel * vec2(0.5, -0.5)).rgb;
    c += texture(source, uv + texel * vec2(-0.5, 0.5)).rgb;
    c += texture(source, uv + texel * vec2(0.5, 0.5)).rgb;
    o_color = vec4(c * 0.25, 1.0);  // blended by adding
}
