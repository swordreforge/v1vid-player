// expect: pass
void mainImage(out vec4 o, vec2 F) {
    vec2 p = (F - 0.5 * iResolution.xy) / iResolution.y;
    float a = iTime * 0.5;
    mat2 r = mat2(cos(a), -sin(a), sin(a), cos(a));
    p = r * p;
    o = vec4(vec3(step(0.0, p.x)), 1.0);
}
