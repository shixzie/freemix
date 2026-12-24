/* Asks for memory until it gets no more, says how much it got, then writes
 * past the end. */
#include "freemix_v1.h"

FM_RUN {
    char text[] = "pages 00";
    int pages;
    while (__builtin_wasm_memory_grow(0, 1) != (__SIZE_TYPE__)-1) {}
    pages = (int)__builtin_wasm_memory_size(0);
    text[6] = '0' + pages / 10;
    text[7] = '0' + pages % 10;
    fm_log((int)text, 8);
    *(volatile char *)(pages * 65536) = 1;
}
