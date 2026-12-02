// expect: pass
// textureLod through a sampler2D parameter, the shape helpers use.
vec4 fetch(sampler2D tex, vec2 uv, float lod) {
    return textureLod(tex, uv, lod);
}

void mainImage(out vec4 o, vec2 F) {
    o = fetch(iChannel0, F / iResolution.xy, 0.0);
}
