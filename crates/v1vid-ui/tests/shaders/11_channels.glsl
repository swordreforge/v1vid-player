// expect: pass
void mainImage(out vec4 o, vec2 F) {
    vec2 uv = F / iResolution.xy;
    o = texture(iChannel0, uv) + 0.5 * texture(iChannel1, uv) + 0.25 * texture(iChannel2, uv);
}
