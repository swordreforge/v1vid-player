// expect: fail
// Naga has no shadow sampler types, and no channel can bind one: the
// comparison samplers are `sampler` with a comparison in WGSL.
float shadowDepth(sampler2DShadow map, vec3 p) {
    return texture(map, p);
}

void mainImage(out vec4 o, vec2 F) {
    o = vec4(shadowDepth(iChannel0, vec3(F, 0.5)));
}
