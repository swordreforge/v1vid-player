// expect: pass
#version 300 es
precision highp float;

void mainImage(out vec4 o, vec2 F) {
    o = vec4(F / iResolution.xy, 0.0, 1.0);
}
