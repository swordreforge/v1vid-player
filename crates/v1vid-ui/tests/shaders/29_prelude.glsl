// expect: pass
// Builtins naga's front-end lacks, provided by the compatibility prelude.
void mainImage(out vec4 o, vec2 F) {
    vec2 uv = F / iResolution.xy;
    vec2 integral;
    vec2 fraction = modf(uv * 3.0, integral);

    int exponent;
    float mantissa = frexp(uv.y + 1.0, exponent);

    mat2 product = matrixCompMult(mat2(1.0, 2.0, 3.0, 4.0), mat2(2.0));
    mat2 outer = outerProduct(vec2(1.0, 2.0), vec2(3.0, 4.0));

    vec4 texel = texture2D(iChannel0, uv);
    bool finite = !any(isnan(fraction)) && !any(isinf(fraction));
    float level = clamp(texel.r + fraction.x + mantissa, 0.0, 1.0);

    o = vec4(level, product[0].x + outer[0].x, float(exponent), finite ? 1.0 : 0.0);
}
