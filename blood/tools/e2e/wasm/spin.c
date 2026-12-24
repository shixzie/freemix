/* Never ends and never waits. */
#include "freemix_v1.h"

FM_RUN {
    volatile unsigned n = 0;
    fm_log(FM_TEXT("spinning"));
    for (;;) n = n * 1664525u + 1013904223u;
}
