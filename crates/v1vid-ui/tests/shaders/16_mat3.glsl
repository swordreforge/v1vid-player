// expect: pass
void mainImage(out vec4 o, vec2 F) {
    vec3 p = vec3(F / iResolution.xy, 1.0);
    float a = iTime;
    mat3 r = mat3(cos(a), 0.0, -sin(a), 0.0, 1.0, 0.0, sin(a), 0.0, cos(a));
    o = vec4(r * p, 1.0);
}
