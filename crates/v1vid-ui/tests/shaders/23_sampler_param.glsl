// expect: pass
vec4 fetch(sampler2D tex, vec2 uv) { return texture(tex, uv); }

void mainImage(out vec4 o, vec2 F) {
    o = fetch(iChannel0, F / iResolution.xy);
}
