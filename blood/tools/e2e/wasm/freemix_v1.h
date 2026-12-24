/* The functions of freemix_v1, for scripts written in C (RC-011).
 *
 * Declare only what you call: every import is a right the script asks for.
 * Text is an address and a length in bytes, without a final zero. An input is
 * a name, or a number: FM_INPUT(3). FM_ANY leaves an input out, where that
 * is allowed. A call that the show refuses ends the script. */
#ifndef FREEMIX_V1_H
#define FREEMIX_V1_H

typedef long long fm_i64;
typedef struct { int at; int len; } fm_text;

#define FM_IMPORT(name) __attribute__((import_module("freemix_v1"), import_name(#name))) extern
#define FM_INPUT(n) (n), 0
#define FM_ANY 0, 0
#define FM_TEXT(s) (int)(s), (int)(sizeof(s) - 1)
#define FM_RUN __attribute__((export_name("run"))) void run(void)

/* state */
FM_IMPORT(program_input) int fm_program_input(void);
FM_IMPORT(preview_input) int fm_preview_input(void);
/* wait: 1 frame or more */
FM_IMPORT(wait) void fm_wait(fm_i64 frames);
/* no right needed; at most 200 bytes */
FM_IMPORT(log) void fm_log(int text, int len);
/* switch */
FM_IMPORT(preview) void fm_preview(int input, int len);
FM_IMPORT(cut) void fm_cut(int input_or_any, int len);
FM_IMPORT(transition) void fm_transition(int effect, int effect_len, fm_i64 frames, int input_or_any, int len);
FM_IMPORT(stinger) void fm_stinger(fm_i64 slot, fm_i64 frames, int input_or_any, int len);
FM_IMPORT(ftb) void fm_ftb(fm_i64 frames);
FM_IMPORT(ftb_off) void fm_ftb_off(fm_i64 frames);
/* overlays */
FM_IMPORT(overlay) void fm_overlay(fm_i64 channel, int input, int len);
FM_IMPORT(overlay_off) void fm_overlay_off(fm_i64 channel);
FM_IMPORT(title_on) void fm_title_on(int input, int len, fm_i64 channel);
FM_IMPORT(title_off) void fm_title_off(int input, int len);
/* scores */
FM_IMPORT(title_number) void fm_title_number(int input, int len, fm_i64 field, fm_i64 value);
FM_IMPORT(title_add) void fm_title_add(int input, int len, fm_i64 field, fm_i64 amount);
/* edit; at most 256 bytes */
FM_IMPORT(title_text) void fm_title_text(int input, int len, fm_i64 field, int text, int text_len);
/* audio; gain in thousandths of a decibel */
FM_IMPORT(gain) void fm_gain(int input, int len, fm_i64 millidb);
FM_IMPORT(mute) void fm_mute(int input, int len);
FM_IMPORT(unmute) void fm_unmute(int input, int len);
/* playback */
FM_IMPORT(playlist_start) void fm_playlist_start(void);
FM_IMPORT(playlist_stop) void fm_playlist_stop(void);
FM_IMPORT(play) void fm_play(int input, int len);
FM_IMPORT(pause) void fm_pause(int input, int len);
FM_IMPORT(restart) void fm_restart(int input, int len);
FM_IMPORT(seek) void fm_seek(int input, int len, fm_i64 frame);
FM_IMPORT(page_next) void fm_page_next(int input, int len);
FM_IMPORT(page_previous) void fm_page_previous(int input, int len);
FM_IMPORT(page_first) void fm_page_first(int input, int len);
FM_IMPORT(page_last) void fm_page_last(int input, int len);
FM_IMPORT(page_goto) void fm_page_goto(int input, int len, fm_i64 page);
/* record, stream */
FM_IMPORT(record_start) void fm_record_start(fm_i64 recorder);
FM_IMPORT(record_stop) void fm_record_stop(fm_i64 recorder);
FM_IMPORT(stream_start) void fm_stream_start(fm_i64 target);
FM_IMPORT(stream_stop) void fm_stream_stop(fm_i64 target);
/* clocks: "start", "pause", "reset", or "set", "adjust", "preset" with
 * nanoseconds; the others ignore the number */
FM_IMPORT(clock) void fm_clock(int name, int len, int operation, int operation_len, fm_i64 nanoseconds);

#endif
