// expect: fail
// A shadow sampler needs a depth texture and a comparison sampler. A channel
// is a colour texture, so there is nothing to bind it to; sample the depth
// channel and compare manually instead.
uniform sampler2DShadow shadowMap;

void mainImage(out vec4 o, vec2 F) {
    o = vec4(texture(shadowMap, vec3(F / iResolution.xy, 0.5)));
}
