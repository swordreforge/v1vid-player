// expect: pass
// The rest of Shadertoy's clock: iTimeDelta and iFrameRate describe the step
// from the previous redraw, iDate is UTC, iSampleRate is a constant and
// iChannelTime matches iTime because no channel carries audio.
void mainImage(out vec4 o, vec2 F) {
    // iFrame is an int on Shadertoy; `min(iFrame, 0)` is the common guard.
    int first = min(iFrame, 0);
    o = vec4(iTimeDelta, iFrameRate, iSampleRate, 1.0);
    o += vec4(iChannelTime[0], iChannelTime[3], 0.0, 0.0);
    o += iDate + vec4(float(first));
}
