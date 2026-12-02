// expect: pass
void mainImage(out vec4 o, vec2 F) {
    vec2 uv = F / iResolution.xy;
    float v = sin(uv.x * 10.0 + iTime) + sin(uv.y * 12.0 - iTime);
    o = vec4(0.5 + 0.5 * cos(vec3(v, v + 2.0, v + 4.0)), 1.0);
}
