// expect: pass
void mainImage(out vec4 o, vec2 F) {
    vec2 uv = F / iResolution.xy;
    o = textureLod(iChannel0, uv, 0.0);
}
