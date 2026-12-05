// expect: pass
// Extended multiply: the signed and unsigned forms, scalar and vector. The
// prelude splits each operand into 16-bit halves.
void mainImage(out vec4 o, vec2 F) {
    int ims;
    int ils;
    imulExtended(int(F.x), -3, ims, ils);

    uint ums;
    uint uls;
    umulExtended(uint(F.y), 0xFFFFFFFFu, ums, uls);

    ivec3 ims3;
    ivec3 ils3;
    imulExtended(ivec3(-1, 2, 0x40000000), ivec3(1), ims3, ils3);

    uvec2 ums2;
    uvec2 uls2;
    umulExtended(uvec2(0x10000u), uvec2(0x10000u), ums2, uls2);

    o = vec4(float(ims + ils), float(ums + uls), float(ims3.x + ils3.y), float(ums2.x + uls2.x));
}
