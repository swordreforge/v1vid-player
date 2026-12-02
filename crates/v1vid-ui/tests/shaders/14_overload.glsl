// expect: pass
float shade(float x) { return x * 0.5; }
vec2 shade(vec2 x) { return x * 0.5; }

void mainImage(out vec4 o, vec2 F) {
    vec2 p = shade(F / iResolution.xy);
    o = vec4(shade(p.x), p.y, 0.0, 1.0);
}
