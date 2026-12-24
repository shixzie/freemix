/* Writes a text that it computes, "Lap 1:23.4", into field 1 of a title. */
#include "freemix_v1.h"

#ifndef TITLE
#define TITLE 2
#endif

static char text[32];

static int number(char *out, int value, int digits) {
    char back[12];
    int n = 0, i;
    do { back[n++] = '0' + value % 10; value /= 10; } while (value || n < digits);
    for (i = 0; i < n; i++) out[i] = back[n - 1 - i];
    return n;
}

FM_RUN {
    volatile int tenths = 834;
    int n = 0;
    const char *head = "Lap ";
    while (*head) text[n++] = *head++;
    n += number(text + n, tenths / 600, 1);
    text[n++] = ':';
    n += number(text + n, tenths % 600 / 10, 2);
    text[n++] = '.';
    n += number(text + n, tenths % 10, 1);
    fm_title_text(FM_INPUT(TITLE), 1, (int)text, n);
}
