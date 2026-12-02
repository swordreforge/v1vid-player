// expect: pass
void mainImage(out vec4 o, vec2 F) {
    int band = int(F.y / iResolution.y * 3.0);
    float v = 0.0;
    switch (band) {
        case 0: v = 0.2; break;
        case 1: v = 0.6; break;
        default: v = 1.0; break;
    }
    o = vec4(vec3(v), 1.0);
}
