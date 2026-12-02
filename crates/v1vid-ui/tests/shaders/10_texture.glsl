// expect: pass
void mainImage(out vec4 o, vec2 F) {
    vec2 uv = F / iResolution.xy;
    vec4 t = texture(iChannel0, uv);
    o = vec4(t.rgb, 1.0);
}
