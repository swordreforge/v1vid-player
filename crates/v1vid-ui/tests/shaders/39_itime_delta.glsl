// expect: fail
// Shadertoy declares these; our header does not yet. iTime and iFrame are
// there, iTimeDelta / iFrameRate / iDate / iSampleRate / iChannelTime are not.
void mainImage(out vec4 o, vec2 F) {
    o = vec4(iTimeDelta, iFrameRate, 0.0, 1.0);
    o += vec4(iSampleRate);
    o += vec4(iChannelTime[0]);
    o += iDate;
}
