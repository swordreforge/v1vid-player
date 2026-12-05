// expect: fail
// A cube sampler needs six faces. A channel is one 2D image, so there is no
// cube view to bind; sample an equirectangular image and convert manually.
uniform samplerCube environment;

void mainImage(out vec4 o, vec2 F) {
    o = vec4(texture(environment, normalize(vec3(F, 1.0))));
}
