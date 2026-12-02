// expect: pass
#define TAU 6.28318530718
#define ROT(a) mat2(cos(a), -sin(a), sin(a), cos(a))

void mainImage(out vec4 o, vec2 F) {
    vec2 p = ROT(iTime) * (F / iResolution.y);
    o = vec4(vec3(0.5 + 0.5 * sin(p.x * TAU)), 1.0);
}
