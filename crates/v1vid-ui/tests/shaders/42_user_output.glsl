// expect: fail
// Naga accepts a second output at location 1 and the module validates; the
// pipeline has one colour target, so the compiler rejects the declaration.
layout(location = 1) out vec4 extra;

void mainImage(out vec4 o, vec2 F) {
    extra = vec4(F, 0.0, 1.0);
    o = vec4(1.0);
}
