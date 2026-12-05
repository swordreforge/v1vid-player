// expect: pass
// channels: 3d,2d
// A volume and a 2D image in one pass: each channel carries its own dimension.
void mainImage(out vec4 o, vec2 F) {
    vec2 uv = F / iResolution.xy;
    o = texture(iChannel0, vec3(uv, 0.5)) + texture(iChannel1, uv);
}
