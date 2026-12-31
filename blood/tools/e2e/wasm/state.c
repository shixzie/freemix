/* Check the numbered reads against Main, then use an ID saved over a wait.
 * The daemon rehearsal starts with Program and Preview set and channel 8
 * empty. It finishes with exactly the same buses. */
#include "freemix_v1.h"

FM_RUN {
    fm_input_id pgm = fm_program_id();
    fm_input_id pvw = fm_preview_id();
    if (pgm == pvw || fm_mix_program_id(1) != pgm || fm_mix_preview_id(1) != pvw ||
        fm_mix_program_input(1) != fm_program_input() ||
        fm_mix_preview_input(1) != fm_preview_input() || fm_overlay_input(8)) return;
    fm_overlay_cut(8, FM_ID_AT(&pvw));
    fm_input_id kept = fm_overlay_id(8);
    if (kept != pvw || fm_overlay_input(8) != fm_preview_input()) return;
    fm_overlay_off_cut(8);
    if (fm_overlay_input(8)) return;
    fm_wait(2);
    fm_cut(FM_ID_AT(&kept));
    if (fm_program_id() != pvw) return;
    fm_cut(FM_ID_AT(&pgm));
    if (fm_program_id() == pgm && fm_preview_id() == pvw)
        fm_log(FM_TEXT("buses restored"));
}
