// expect: pass
// naga lowers mat2(vec4) to a matrix compose with a 4-vector component,
// which its own validator rejects; the compiler splits the call instead.
void mainImage(out vec4 o, vec2 F) {
    mat2 rot = mat2(vec4(1.0, 0.0, 0.0, 1.0));
    o = vec4(rot * (F / iResolution.xy), 0.0, 1.0);
}
