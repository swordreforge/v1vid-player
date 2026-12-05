// expect: fail
// Naga accepts a user uniform at binding 9 and the module validates; the
// runtime only builds bindings 0-8, so the compiler rejects the declaration.
layout(std140, binding = 9) uniform Extra {
    vec4 tint;
};

void mainImage(out vec4 o, vec2 F) {
    o = tint;
}
