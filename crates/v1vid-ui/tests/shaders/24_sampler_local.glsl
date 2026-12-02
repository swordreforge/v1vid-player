// expect: pass
void mainImage(out vec4 o, vec2 F) {
    sampler2D s = iChannel0;
    o = texture(s, F / iResolution.xy);
}
