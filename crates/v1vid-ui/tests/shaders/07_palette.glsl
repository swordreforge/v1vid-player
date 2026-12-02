// expect: pass
vec3 palette(float t) {
    return mix(vec3(0.9, 0.2, 0.2), vec3(0.2, 0.4, 0.9), smoothstep(0.0, 1.0, t));
}

void mainImage(out vec4 o, vec2 F) {
    o = vec4(palette(F.x / iResolution.x), 1.0);
}
