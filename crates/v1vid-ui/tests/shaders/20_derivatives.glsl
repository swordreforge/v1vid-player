// expect: pass
void mainImage(out vec4 o, vec2 F) {
    vec2 uv = F / iResolution.xy;
    float w = fwidth(uv.x) + dFdx(uv.y);
    o = vec4(vec3(w * 50.0), 1.0);
}
