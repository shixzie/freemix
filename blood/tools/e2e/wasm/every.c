/* Calls every function of freemix_v1.h once. It is never run: a test of
 * pkgs/script holds its imports against the functions that a module may call.
 * Add a new function here too. */
#include "freemix_v1.h"

static fm_i64 number;
static int at;
static volatile int sink;

FM_RUN {
    sink = fm_program_input();
    sink = fm_preview_input();
    fm_wait(number);
    fm_log(at, at);
    fm_preview(at, at);
    sink = fm_try_preview(at, at);
    fm_cut(at, at);
    sink = fm_try_cut(at, at);
    fm_transition(at, at, number, at, at);
    sink = fm_try_transition(at, at, number, at, at);
    fm_stinger(number, number, at, at);
    sink = fm_try_stinger(number, number, at, at);
    fm_ftb(number);
    sink = fm_try_ftb(number);
    fm_ftb_off(number);
    sink = fm_try_ftb_off(number);
    fm_overlay(number, at, at);
    sink = fm_try_overlay(number, at, at);
    fm_overlay_off(number);
    sink = fm_try_overlay_off(number);
    fm_title_on(at, at, number);
    sink = fm_try_title_on(at, at, number);
    fm_title_off(at, at);
    sink = fm_try_title_off(at, at);
    fm_title_number(at, at, number, number);
    sink = fm_try_title_number(at, at, number, number);
    fm_title_add(at, at, number, number);
    sink = fm_try_title_add(at, at, number, number);
    fm_title_text(at, at, number, at, at);
    sink = fm_try_title_text(at, at, number, at, at);
    fm_gain(at, at, number);
    sink = fm_try_gain(at, at, number);
    fm_mute(at, at);
    sink = fm_try_mute(at, at);
    fm_unmute(at, at);
    sink = fm_try_unmute(at, at);
    fm_playlist_start();
    sink = fm_try_playlist_start();
    fm_playlist_stop();
    sink = fm_try_playlist_stop();
    fm_play(at, at);
    sink = fm_try_play(at, at);
    fm_pause(at, at);
    sink = fm_try_pause(at, at);
    fm_restart(at, at);
    sink = fm_try_restart(at, at);
    fm_seek(at, at, number);
    sink = fm_try_seek(at, at, number);
    fm_page_next(at, at);
    sink = fm_try_page_next(at, at);
    fm_page_previous(at, at);
    sink = fm_try_page_previous(at, at);
    fm_page_first(at, at);
    sink = fm_try_page_first(at, at);
    fm_page_last(at, at);
    sink = fm_try_page_last(at, at);
    fm_page_goto(at, at, number);
    sink = fm_try_page_goto(at, at, number);
    fm_record_start(number);
    sink = fm_try_record_start(number);
    fm_record_stop(number);
    sink = fm_try_record_stop(number);
    fm_stream_start(number);
    sink = fm_try_stream_start(number);
    fm_stream_stop(number);
    sink = fm_try_stream_stop(number);
    fm_clock(at, at, at, at, number);
    sink = fm_try_clock(at, at, at, at, number);
    fm_overlay_cut(number, at, at);
    sink = fm_try_overlay_cut(number, at, at);
    fm_overlay_off_cut(number);
    sink = fm_try_overlay_off_cut(number);
    fm_title_on_cut(at, at, number);
    sink = fm_try_title_on_cut(at, at, number);
    fm_title_off_cut(at, at);
    sink = fm_try_title_off_cut(at, at);
}
