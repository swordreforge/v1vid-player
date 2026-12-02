// expect: pass
void mainImage(out vec4 o, vec2 F) {
    vec2 uv = F / iResolution.xy;
    if (uv.x > 0.5) discard;
    o = vec4(uv, 0.0, 1.0);
}
