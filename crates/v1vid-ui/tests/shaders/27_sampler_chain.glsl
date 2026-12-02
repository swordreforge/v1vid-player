// expect: pass
vec4 inner(sampler2D tex, vec2 uv) { return texture(tex, uv); }
vec4 outer(sampler2D tex, vec2 uv) { return inner(tex, uv) * 0.5; }

void mainImage(out vec4 o, vec2 F) {
    o = outer(iChannel0, F / iResolution.xy);
}
