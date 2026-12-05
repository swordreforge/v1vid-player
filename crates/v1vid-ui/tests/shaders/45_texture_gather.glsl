// expect: pass
// textureGather is not known to naga's GLSL front-end; the prelude samples
// the 2x2 footprint and the rewriter specialises it per channel.
void mainImage(out vec4 o, vec2 F) {
    vec2 uv = F / iResolution.xy;
    vec4 a = textureGather(iChannel0, uv);
    vec4 b = textureGather(iChannel1, uv, 1);
    vec4 c = textureGatherOffset(iChannel2, uv, ivec2(1, 0));
    vec4 d = textureGatherOffset(iChannel3, uv, ivec2(-1, 0), 2);
    o = a + b + c + d;
}
