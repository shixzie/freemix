/* Project-owned FFGL 2.x test effect. No SDK, device, files or windows.
   Copy an actual GL texture right-to-left, then paint just the blue channel. */
#include <stdint.h>
#include <string.h>
#if defined(FM_FAILURES) || defined(FM_SLOW_SCAN)
#include <stdlib.h>
#include <unistd.h>
#endif

extern void glGenFramebuffers(int, unsigned *);
extern void glBindFramebuffer(unsigned, unsigned);
extern void glFramebufferTexture2D(unsigned, unsigned, unsigned, unsigned, int);
extern void glBlitFramebuffer(int, int, int, int, int, int, int, int, unsigned, unsigned);
extern void glColorMask(unsigned char, unsigned char, unsigned char, unsigned char);
extern void glClearColor(float, float, float, float);
extern void glClear(unsigned);
extern void glDeleteFramebuffers(int, const unsigned *);

struct info { uint32_t major, minor; char id[4], name[16]; uint32_t type; };
struct texture { unsigned width, height, tw, th, handle; };
struct picture { uint32_t count; struct texture **images; unsigned output; };
struct value { uint32_t param, element; uintptr_t bits; };

#ifndef FM_ROLE
#define FM_ROLE 0
#endif
static const struct info meta = {2, 3, {'F', 'M', '0', '1' + FM_ROLE}, "Mirror", FM_ROLE};
static unsigned input;
static const char *labels[] = {"Blue", "Level", "Envelope", "Onset", "Band 4", "Spectrum",
#ifdef FM_PROPERTIES
    "Mode", "Steps", "Active",
#endif
};
#define PARAMS (sizeof(labels) / sizeof(*labels))
static float param[PARAMS];
static double seconds;

uintptr_t plugMain(uint32_t op, uintptr_t value, uintptr_t instance) {
#ifdef FM_SLOW_SCAN
    if (op == 34) sleep(10);
#endif
    switch (op) {
    case 0: return (uintptr_t)&meta;
    case 34: case 2: return 0;
#ifdef FM_SHOW_CLOCK
    /* The daemon grants these three slots pictures only. Do not request
       the probe's audio buffer or its five sound-driven controls. */
    case 4: return 1;
#else
    case 4: return PARAMS;
#endif
    case 5: return value < PARAMS ? (uintptr_t)labels[value] : 0;
    case 6: return value == 0 ? 0x3e800000 : 0;
    case 15: return value == 5 ? 12 : value == 6 ? 11 : value == 7 ? 13 : value == 8 ? 0 : 10;
    case 31: return value == 5 ? 513 : value == 6 ? 3 : 0;
    case 32: return value == 5;
#ifdef FM_PROPERTIES
    case 35: case 36: {
        static const char *names[] = {"Off", "Blend", "Full"};
        static const unsigned bits[] = {0, 0x40a00000, 0x41100000};
        const uint32_t *v = (void *)value;
        if (v[0] != 6 || v[1] >= 3) return UINT32_MAX;
        return op == 35 ? (uintptr_t)names[v[1]] : bits[v[1]];
    }
    case 41: {
        uint32_t *v = (void *)value;
        const float limits[] = {-2.0f, 8.0f};
        if (v[0] != 7) return UINT32_MAX;
        memcpy(v + 1, limits, sizeof(limits));
        return 0;
    }
#endif
    case 18:
        glGenFramebuffers(1, &input);
        return (uintptr_t)&input;
    case 19:
        glDeleteFramebuffers(1, &input);
        return 0;
    }
    if (instance != (uintptr_t)&input) return UINT32_MAX;
    switch (op) {
    case 8: case 37: {
        struct value *v = (void *)value;
        if (op == 37 && v->param == 5 && v->element != 32) return 0;
        if (v->param >= PARAMS || (v->param == 5) != (op == 37)) return UINT32_MAX;
        memcpy(&param[v->param], &v->bits, sizeof(float));
        return 0;
    }
    case 20: seconds = *(double *)value; return 0;
    case 17: {
#ifdef FM_FAILURES
        /* Isolated test-only worker. An ordinary value still draws. */
        if (param[0] == 0.0f) _Exit(71);
        if (param[0] == 1.0f) sleep(5);
#endif
        struct picture *p = (void *)value;
        unsigned count = FM_ROLE == 0 ? 1 : (FM_ROLE == 1 ? 0 : 2);
        if (!p || p->count != count || !p->output || seconds < 0) return UINT32_MAX;
#ifdef FM_PROPERTIES
        float enabled = seconds * 16 == 10 ? 1.0f : 0.0f;
        if (param[6] != enabled * 5 || param[7] != enabled * 5 || param[8] != enabled) return UINT32_MAX;
#endif
#ifndef FM_SHOW_CLOCK
        if (seconds == 0) return UINT32_MAX;
        int tone = (int)(seconds * 16) & 1;
        for (int i = 1; i < 6; ++i)
            if (tone ? param[i] < 0.2f : param[i] != 0.0f) return UINT32_MAX;
#endif
        glBindFramebuffer(0x8ca9, p->output);
        if (!count) {
#ifdef FM_SHOW_CLOCK
            /* The recording runs at 30000/1001. Adjacent frames differ by
               31 codes even after the tolerance of the pixel comparison. */
            unsigned tick = (unsigned)(seconds * 30000.0 / 1001.0 + 0.5);
            glClearColor(param[0], (float)((tick * 31u) & 255u) / 255.0f, 0, 1);
#else
            glClearColor(param[0], (float)(seconds * 16 / 255), 0, 1);
#endif
            glClear(0x4000);
            return 0;
        }
        glBindFramebuffer(0x8ca8, input);
        for (unsigned i = 0; i < count; ++i) {
            struct texture *t = p->images[i];
            int lo = i * t->width / count, hi = (i + 1) * t->width / count;
            glFramebufferTexture2D(0x8ca8, 0x8ce0, 0x0de1, t->handle, 0);
            glBlitFramebuffer(t->width - lo, 0, t->width - hi, t->height, lo, 0, hi, t->height, 0x4000, 0x2600);
        }
        glColorMask(0, 0, 1, 0);
        glClearColor(0, 0, param[0], 0);
        glClear(0x4000);
        glColorMask(1, 1, 1, 1);
        return 0;
    }
    }
    return UINT32_MAX;
}
