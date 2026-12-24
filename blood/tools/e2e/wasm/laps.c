/* Counts in its memory and says so every 60 frames. It shows whether a run
   that was saved goes on with the memory it had. */
#include "freemix_v1.h"

static int laps;
static char text[16];

FM_RUN {
    for (;;) {
        int n = 0, value = ++laps, k = 1000;
        const char *head = "lap ";
        while (*head) text[n++] = *head++;
        while (k > value && k > 1) k /= 10;
        for (; k; k /= 10) text[n++] = '0' + value / k % 10;
        fm_log((int)text, n);
        fm_cut(FM_INPUT(laps % 3 + 1));
        fm_wait(60);
    }
}
