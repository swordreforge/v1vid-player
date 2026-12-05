// expect: pass
// GLSL 4.5's bool-selector mix (scaler and the three vector sizes). Naga's
// front-end does not know this overload; HEADER_HELPERS supplies it.
void mainImage(out vec4 o, vec2 F) {
    float s = mix(0.0, 1.0, F.x > 0.5);
    vec2 a = mix(vec2(0.0), vec2(1.0), bvec2(true, false));
    vec3 b = mix(vec3(0.0), vec3(1.0), bvec3(F.x > 0.5, true, false));
    vec4 c = mix(vec4(0.0), vec4(1.0), bvec4(true, false, F.y > 0.5, false));
    o = vec4(s, a.x, b.y, c.z);
}
