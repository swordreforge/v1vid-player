// expect: pass
void mainImage(out vec4 o, vec2 F) {
    vec3 col = vec3(0.0);
    for (float i = 1.0; i < 20.0; i++) {
        col += vec3(0.01) * sin(i + F.x * 0.01);
    }
    o = vec4(col, 1.0);
}
