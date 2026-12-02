// expect: pass
void mainImage(out vec4 o, vec2 F) {
    o = texelFetch(iChannel0, ivec2(F), 0);
}
