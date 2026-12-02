// expect: pass
void mainImage(out vec4 o, vec2 F) {
    vec2 uv = F / iResolution.xy;
    o = vec4(uv, 0.5 + 0.5 * sin(iTime), 1.0);
}
