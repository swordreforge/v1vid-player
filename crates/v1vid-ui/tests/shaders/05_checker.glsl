// expect: pass
void mainImage(out vec4 o, vec2 F) {
    vec2 uv = F / iResolution.y * 8.0;
    float c = mod(floor(uv.x) + floor(uv.y), 2.0);
    o = vec4(vec3(c), 1.0);
}
