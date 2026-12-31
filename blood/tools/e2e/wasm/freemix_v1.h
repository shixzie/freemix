/* The functions of freemix_v1, for scripts written in C (RC-011).
 *
 * Declare only what you call: every import is a right the script asks for.
 * Text is an address and a length in bytes, without a final zero. An input is
 * a name, its place in the input list from 1 (FM_INPUT(3)), or its ID.
 * Places move when an input is removed or moved. To keep the same input
 * across a wait, keep its whole ID and pass its address, for example
 *
 *     fm_input_id back = fm_program_id();
 *     fm_wait(30);
 *     fm_cut(FM_ID_AT(&back));
 *
 * FM_ID(50) is the short form for IDs that fit in 32 bits. FM_ANY leaves
 * an input out, where that is allowed.
 *
 * For an input a length of -1 means a 32-bit ID. With -2 the address
 * points to an eight-byte ID in module memory. Check the result of any
 * search before passing it as a length. Negative values can name an input.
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
typedef unsigned long long fm_input_id;
typedef struct { int at; int len; } fm_text;

#define FM_IMPORT(name) __attribute__((import_module("freemix_v1"), import_name(#name))) extern
/* fm_NAME and fm_try_NAME */
#define FM_ACTION(name, ...) \
    __attribute__((import_module("freemix_v1"), import_name(#name))) extern void fm_##name(__VA_ARGS__); \
    __attribute__((import_module("freemix_v1"), import_name("try_" #name))) extern int fm_try_##name(__VA_ARGS__)
#define FM_INPUT(n) (n), 0
#define FM_ID(n) (int)(n), -1
static inline int fm_id_address(const fm_input_id *id) { return (int)id; }
#define FM_ID_AT(p) fm_id_address(p), -2
#define FM_ANY 0, 0
#define FM_TEXT(s) (int)(s), (int)(sizeof(s) - 1)
#define FM_RUN __attribute__((export_name("run"))) void run(void)

/* state. The _input functions give a place, or 0 if there is no input.
 * The _id functions give the same input's ID and fail if there is none.
 * Mix 1 is Main. Mixes run from 1 to 16 and overlay channels from 1 to 8.
 * Asking for a mix the show does not have ends the run. */
FM_IMPORT(program_input) int fm_program_input(void);
FM_IMPORT(preview_input) int fm_preview_input(void);
FM_IMPORT(mix_program_input) int fm_mix_program_input(fm_i64 mix);
FM_IMPORT(mix_preview_input) int fm_mix_preview_input(fm_i64 mix);
FM_IMPORT(overlay_input) int fm_overlay_input(fm_i64 channel);
FM_IMPORT(program_id) fm_input_id fm_program_id(void);
FM_IMPORT(preview_id) fm_input_id fm_preview_id(void);
FM_IMPORT(mix_program_id) fm_input_id fm_mix_program_id(fm_i64 mix);
FM_IMPORT(mix_preview_id) fm_input_id fm_mix_preview_id(fm_i64 mix);
FM_IMPORT(overlay_id) fm_input_id fm_overlay_id(fm_i64 channel);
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
