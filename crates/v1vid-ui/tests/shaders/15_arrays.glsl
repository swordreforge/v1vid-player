// expect: pass
const vec3 palette[3] = vec3[3](vec3(1.0, 0.2, 0.2), vec3(0.2, 1.0, 0.4), vec3(0.2, 0.4, 1.0));

void mainImage(out vec4 o, vec2 F) {
    int i = int(mod(F.x / iResolution.x * 3.0, 3.0));
    o = vec4(palette[i], 1.0);
}
