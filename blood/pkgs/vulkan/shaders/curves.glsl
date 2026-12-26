// The curves of pkgs/color/lanes.blood, step for step. A device's own pow() may be off by more than the dither leaves room
// for, and differs from card to card; sums and products do not.
#define CURVE_LINEAR 0u
#define CURVE_SRGB 1u
#define CURVE_REC709 2u
#define CURVE_GAMMA22 3u
#define CURVE_GAMMA24 4u
#define CURVE_PQ 5u
#define CURVE_HLG 6u

float log2_of(float x) {
    int i = floatBitsToInt(x);
    int e = (i - 0x3f3504f3) >> 23;
    precise float m = intBitsToFloat(i - (e << 23));
    precise float t = (m - 1.0) / (m + 1.0);
    precise float s = t * t;
    precise float r = s * (s * (s * (s * 0.3205989 + 0.4121986) + 0.577078) + 0.9617967) + 2.8853901;
    precise float y = t * r + float(e);
    return y;
}

float exp2_of(float v) {
    precise float y = clamp(v, -126.0, 126.9);
    precise float whole = floor(y + 0.5);
    precise float f = y - whole;
    precise float r = f * (f * (f * (f * (f * (f * 0.0001540353 + 0.0013333558) + 0.009618129) + 0.05550411) + 0.2402265) + 0.6931472) + 1.0;
    return intBitsToFloat(floatBitsToInt(r) + (int(whole) << 23));
}

float pow_of(float x, float p) {
    precise float y = log2_of(x) * p;
    return exp2_of(y);
}

// Not finite reads as zero; by the bits, as a compiler may assume that there are no such numbers.
float finite_of(float v) { return (floatBitsToUint(v) & 0x7f800000u) == 0x7f800000u ? 0.0 : v; }

float light_of(uint curve, float v) {
    float x = finite_of(v);
    precise float a = min(abs(x), 1.0e18);
    precise float y = 0.0;
    if (curve == CURVE_LINEAR) return x;
    if (curve == CURVE_PQ) {
        precise float p = pow_of(clamp(x, 1.0e-30, 1.0), 1.0 / 78.84375);
        precise float up = p - 0.8359375;
        if (up <= 0.0) return 0.0;
        y = pow_of(max(up, 1.0e-6) / (18.8515625 - 18.6875 * p), 1.0 / 0.1593017578125) * 100.0;
        return y;
    }
    if (curve == CURVE_SRGB) y = a <= 12.92 * 0.00313066844250063 ? a * (1.0 / 12.92) : pow_of((a + 0.055) * (1.0 / 1.055), 2.4);
    else if (curve == CURVE_REC709) y = a < 4.5 * 0.018053968510807 ? a * (1.0 / 4.5) : pow_of((a + 0.099296826809442) * (1.0 / 1.099296826809442), 1.0 / 0.45);
    else if (curve == CURVE_HLG) {
        a = min(a, 2.0);
        y = a <= 0.5 ? a * a * (1.0 / 3.0) : (exp2_of((a - 0.559910729529562) * (1.442695 / 0.17883277)) + 0.28466892) * (1.0 / 12.0);
    } else y = a > 1.0e-15 ? pow_of(a, curve == CURVE_GAMMA22 ? 2.2 : 2.4) : 0.0;
    return x < 0.0 ? -y : y;
}

float signal_of(uint curve, float v) {
    float x = finite_of(v);
    precise float a = min(abs(x), 1.0e18);
    precise float y = 0.0;
    if (curve == CURVE_LINEAR) return x;
    if (curve == CURVE_PQ) {
        precise float p = pow_of(clamp(x * 0.01, 1.0e-30, 1.0), 0.1593017578125);
        y = pow_of((0.8359375 + 18.8515625 * p) / (1.0 + 18.6875 * p), 78.84375);
        return y;
    }
    if (curve == CURVE_SRGB) y = a <= 0.00313066844250063 ? a * 12.92 : pow_of(a, 1.0 / 2.4) * 1.055 - 0.055;
    else if (curve == CURVE_REC709) y = a < 0.018053968510807 ? a * 4.5 : pow_of(a, 0.45) * 1.099296826809442 - 0.099296826809442;
    else if (curve == CURVE_HLG) y = a <= 1.0 / 12.0 ? sqrt(a * 3.0) : log2_of(max(a * 12.0 - 0.28466892, 0.5)) * (0.17883277 * 0.6931472) + 0.559910729529562;
    else y = a > 1.0e-30 ? pow_of(a, curve == CURVE_GAMMA22 ? 1.0 / 2.2 : 1.0 / 2.4) : 0.0;
    return x < 0.0 ? -y : y;
}

vec3 turned(float m[9], vec3 v) {
    precise vec3 y = vec3(m[0] * v.r + m[1] * v.g + m[2] * v.b, m[3] * v.r + m[4] * v.g + m[5] * v.b, m[6] * v.r + m[7] * v.g + m[8] * v.b);
    return y;
}

float luminance(vec3 v) {
    precise float y = 0.2627 * v.r + 0.6780 * v.g + 0.0593 * v.b;
    return y;
}
