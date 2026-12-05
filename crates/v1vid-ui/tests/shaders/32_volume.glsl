// expect: pass
// channels: 3d
// A volume channel is declared texture3D, so one channel takes a vec3.
void mainImage(out vec4 o, vec2 F) {
    vec3 p = vec3(F / iResolution.xy, 0.5 + 0.5 * sin(iTime));
    o = texture(iChannel0, p);
}
