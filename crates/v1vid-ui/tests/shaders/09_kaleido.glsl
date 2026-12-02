// expect: pass
void mainImage(out vec4 o, vec2 F) {
    vec2 p = (F - 0.5 * iResolution.xy) / iResolution.y;
    float a = atan(p.y, p.x);
    a = abs(mod(a, 0.785398) - 0.392699);
    o = vec4(vec3(cos(a * 8.0)), 1.0);
}
