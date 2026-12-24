// What ordinary C++ needs: virtual calls, structs copied by value, big arrays,
// float to integer conversions and two results. Writes a line that it computes
// into the log, and nothing into the show.
#include "freemix_v1.h"

// There is no C library. Without no_builtin these would call themselves.
#define FM_OWN(name) extern "C" __attribute__((no_builtin(name)))
FM_OWN("memcpy") void *memcpy(void *to, const void *from, __SIZE_TYPE__ n) {
    for (__SIZE_TYPE__ i = 0; i < n; i++) ((char *)to)[i] = ((const char *)from)[i];
    return to;
}
FM_OWN("memset") void *memset(void *to, int value, __SIZE_TYPE__ n) {
    for (__SIZE_TYPE__ i = 0; i < n; i++) ((char *)to)[i] = (char)value;
    return to;
}

struct Text {
    char bytes[160];
    int used;
    void put(const char *s) { while (*s && used < 159) bytes[used++] = *s++; }
    void number(long long n) {
        char back[20];
        int k = 0;
        if (n < 0) { put("-"); n = -n; }
        do { back[k++] = char('0' + n % 10); n /= 10; } while (n);
        while (k) { char one[2] = {back[--k], 0}; put(one); }
    }
};

struct Rule { virtual int points(double pace) const = 0; };
struct Steady : Rule { int points(double pace) const override { return int(pace * 10.0); } };
struct Bonus : Rule { int points(double pace) const override { return int(pace * pace) + (signed char)(int(pace) * 40); } };

struct Team { char name[60]; int score; };
struct Split { long long whole, rest; };

static const Steady steady;
static const Bonus bonus;
static const Rule *volatile const rules[] = {&steady, &bonus};
static const Team first[] = {{"North", 3}, {"South", 5}, {"East", 1}, {"West", 4}};

__attribute__((noinline)) static Split split(long long n, long long by) { return {n / by, n % by}; }

FM_RUN {
    Team teams[4];
    Text line;
    memset(&line, 0, sizeof line);
    memcpy(teams, first, sizeof teams);
    for (int i = 0; i < 4; i++) teams[i].score += rules[i % 2]->points(1.5 + i);
    for (int i = 1; i < 4; i++)
        for (int k = i; k > 0 && teams[k].score > teams[k - 1].score; k--) {
            Team held = teams[k];
            teams[k] = teams[k - 1];
            teams[k - 1] = held;
        }
    for (const Team &t : teams) {
        line.put(t.name);
        line.put(" ");
        line.number(t.score);
        line.put(" ");
    }
    Split s = split(-123456789012LL, 1000);
    line.number(s.whole);
    line.put(".");
    line.number(s.rest);
    fm_log((int)(__SIZE_TYPE__)line.bytes, line.used);
}
