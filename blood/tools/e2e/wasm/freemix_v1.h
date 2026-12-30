/* The functions of freemix_v1, for scripts written in C (RC-011).
 *
 * Declare only what you call: every import is a right the script asks for.
 * Text is an address and a length in bytes, without a final zero. An input is
 * a name, its place in the input list, from 1: FM_INPUT(3), or its ID:
 * FM_ID(50). Places move when an input is removed or moved, names and IDs do
 * not. fm_program_input and fm_preview_input give places. FM_ANY leaves an
 * input out, where that is allowed.
 *
 * For an input a length of -1 means an ID. If your search for a name gives -1
 * for "not found" and you pass that on as the length, the address is taken as
 * an ID and can reach an input. Check it first.
 *
 * Every action has two forms. fm_cut ends the script when the show refuses
 * it. fm_try_cut returns 1 when the show accepted it and 0 when the show is
 * in the way, such as a transition that still runs; the script goes on. Then
 * wait a frame or more before the same command or another fm_try_ call. A
 * missing right or input, a wrong argument and a spent budget end the script
 * in both forms. */
#ifndef FREEMIX_V1_H
#define FREEMIX_V1_H

typedef long long fm_i64;
typedef struct { int at; int len; } fm_text;

#define FM_IMPORT(name) __attribute__((import_module("freemix_v1"), import_name(#name))) extern
/* fm_NAME and fm_try_NAME */
#define FM_ACTION(name, ...) \
    __attribute__((import_module("freemix_v1"), import_name(#name))) extern void fm_##name(__VA_ARGS__); \
    __attribute__((import_module("freemix_v1"), import_name("try_" #name))) extern int fm_try_##name(__VA_ARGS__)
#define FM_INPUT(n) (n), 0
#define FM_ID(n) (int)(n), -1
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
FM_ACTION(preview, int input, int len);
FM_ACTION(cut, int input_or_any, int len);
FM_ACTION(transition, int effect, int effect_len, fm_i64 frames, int input_or_any, int len);
FM_ACTION(stinger, fm_i64 slot, fm_i64 frames, int input_or_any, int len);
FM_ACTION(ftb, fm_i64 frames);
FM_ACTION(ftb_off, fm_i64 frames);
/* overlays: with the transition that the channel is set up with; the _cut forms at once */
FM_ACTION(overlay, fm_i64 channel, int input, int len);
FM_ACTION(overlay_off, fm_i64 channel);
FM_ACTION(title_on, int input, int len, fm_i64 channel);
FM_ACTION(title_off, int input, int len);
FM_ACTION(overlay_cut, fm_i64 channel, int input, int len);
FM_ACTION(overlay_off_cut, fm_i64 channel);
FM_ACTION(title_on_cut, int input, int len, fm_i64 channel);
FM_ACTION(title_off_cut, int input, int len);
/* scores */
FM_ACTION(title_number, int input, int len, fm_i64 field, fm_i64 value);
FM_ACTION(title_add, int input, int len, fm_i64 field, fm_i64 amount);
/* edit; at most 256 bytes */
FM_ACTION(title_text, int input, int len, fm_i64 field, int text, int text_len);
/* audio; gain in thousandths of a decibel */
FM_ACTION(gain, int input, int len, fm_i64 millidb);
FM_ACTION(mute, int input, int len);
FM_ACTION(unmute, int input, int len);
/* playback */
FM_ACTION(playlist_start, void);
FM_ACTION(playlist_stop, void);
FM_ACTION(play, int input, int len);
FM_ACTION(pause, int input, int len);
FM_ACTION(restart, int input, int len);
FM_ACTION(seek, int input, int len, fm_i64 frame);
/* pages of a slideshow, counted from 0; a turn past either end stays there */
FM_ACTION(page_next, int input, int len);
FM_ACTION(page_previous, int input, int len);
FM_ACTION(page_first, int input, int len);
FM_ACTION(page_last, int input, int len);
FM_ACTION(page_goto, int input, int len, fm_i64 page);
/* record, stream */
FM_ACTION(record_start, fm_i64 recorder);
FM_ACTION(record_stop, fm_i64 recorder);
FM_ACTION(stream_start, fm_i64 target);
FM_ACTION(stream_stop, fm_i64 target);
/* clocks: "start", "pause" or "reset", which ignore the number, or "set" or
 * "adjust" with nanoseconds */
FM_ACTION(clock, int name, int len, int operation, int operation_len, fm_i64 nanoseconds);

#endif
