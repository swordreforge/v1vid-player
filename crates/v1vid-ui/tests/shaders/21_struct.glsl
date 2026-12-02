// expect: pass
struct Ray { vec3 origin; vec3 direction; };

void mainImage(out vec4 o, vec2 F) {
    Ray r;
    r.origin = vec3(0.0);
    r.direction = normalize(vec3(F / iResolution.xy - 0.5, 1.0));
    o = vec4(vec3(length(r.direction)), 1.0);
}
