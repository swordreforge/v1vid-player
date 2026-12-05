// expect: pass
// One channel is not one lookup: the same binding serves texture, textureLod
// and texelFetch in the same pass.
void mainImage(out vec4 o, vec2 F) {
    vec2 uv = F / iResolution.xy;
    vec4 filtered = texture(iChannel0, uv);
    vec4 lod = textureLod(iChannel0, uv, 0.0);
    vec4 texel = texelFetch(iChannel0, ivec2(F), 0);
    o = 0.25 * (filtered + lod) + 0.5 * texel;
}
