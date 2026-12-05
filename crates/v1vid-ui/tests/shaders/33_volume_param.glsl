// expect: pass
// channels: 3d
// A `sampler3D` parameter is not a type naga accepts; glsl_fix specialises
// the function per call site, the same way it does for `sampler2D`.
vec4 sampleVolume(sampler3D vol, vec3 p) {
    return texture(vol, p);
}

void mainImage(out vec4 o, vec2 F) {
    o = sampleVolume(iChannel0, vec3(F / iResolution.xy, 0.5));
}
