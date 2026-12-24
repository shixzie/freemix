/* Cuts to the next of three inputs every 5 frames until somebody stops it. */
#include "freemix_v1.h"

FM_RUN {
    fm_log(FM_TEXT("cutter runs"));
    for (;;) {
        int next = fm_program_input() % 3 + 1;
        fm_cut(FM_INPUT(next));
        fm_wait(5);
    }
}
