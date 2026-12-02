// expect: pass
float map(vec3 p) { return length(p) - 0.8; }

void mainImage(out vec4 o, vec2 F) {
    vec2 uv = (F - 0.5 * iResolution.xy) / iResolution.y;
    vec3 ro = vec3(0.0, 0.0, 2.0);
    vec3 rd = normalize(vec3(uv, -1.0));
    float t = 0.0;
    for (int i = 0; i < 80; i++) {
        float d = map(ro + rd * t);
        if (d < 0.001) break;
        t += d;
    }
    o = vec4(vec3(1.0 / (1.0 + t * t)), 1.0);
}
