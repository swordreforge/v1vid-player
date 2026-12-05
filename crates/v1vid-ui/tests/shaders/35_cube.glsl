// expect: fail
// A cube map needs six faces, and one channel binds one texture, so there is
// no cube view to sample. The `samplerCube` parameter itself is specialised
// away; the failure is that the substituted channel is a 2D sampler.
vec4 face(samplerCube cube, vec3 direction) {
    return texture(cube, direction);
}

void mainImage(out vec4 o, vec2 F) {
    o = face(iChannel0, vec3(F, 1.0));
}
