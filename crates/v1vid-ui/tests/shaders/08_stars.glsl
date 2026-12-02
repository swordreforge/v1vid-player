// expect: pass
float hash(vec2 p) { return fract(sin(dot(p, vec2(41.0, 289.0))) * 45758.5453); }

void mainImage(out vec4 o, vec2 F) {
    vec2 g = floor(F / 24.0);
    float s = step(0.96, hash(g));
    o = vec4(vec3(s), 1.0);
}
