// expect: fail
// Channels are sampled textures; there is no storage image binding, so
// imageLoad/imageStore have nothing to reach.
void mainImage(out vec4 o, vec2 F) {
    imageStore(iChannel0, ivec2(F), vec4(1.0));
    o = imageLoad(iChannel0, ivec2(F));
}
