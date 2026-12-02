// expect: pass
void mainImage(out vec4 o, vec2 F) {
    vec2 m = iMouse.xy / iResolution.xy;
    o = vec4(F / iResolution.xy, m.x, 1.0);
}
