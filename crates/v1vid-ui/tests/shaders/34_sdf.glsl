// expect: pass
// A raymarched signed distance field: the common shape of the shaders this
// player has to compile.
float sdSphere(vec3 p, float r) {
    return length(p) - r;
}

float map(vec3 p) {
    return min(sdSphere(p, 0.5), p.y + 0.5);
}

void mainImage(out vec4 o, vec2 F) {
    vec2 uv = (F - 0.5 * iResolution.xy) / iResolution.y;
    vec3 origin = vec3(0.0, 0.0, -2.0);
    vec3 ray = normalize(vec3(uv, 1.0));
    float t = 0.0;
    for (int i = 0; i < 64; i++) {
        float d = map(origin + ray * t);
        if (d < 0.001) {
            break;
        }
        t += d;
    }
    o = vec4(vec3(t / 4.0), 1.0);
}
