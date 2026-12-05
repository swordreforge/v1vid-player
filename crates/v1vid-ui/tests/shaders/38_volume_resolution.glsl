// expect: pass
// channels: 3d
// iChannelResolution.z is the slice count of a volume channel.
void mainImage(out vec4 o, vec2 F) {
    float slices = iChannelResolution[0].z;
    vec3 p = vec3(F / iResolution.xy, 0.5);
    o = texture(iChannel0, p) * (slices / 32.0);
}
