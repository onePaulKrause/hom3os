/* The checks' own game: it tries everything a pack may call and shows what it found in its
 * picture (gamecheck.rs reads it back). Not a game to play, never copied to a board.
 * Built with: clang --target=wasm32 -O2 -mbulk-memory -nostdlib -Wl,--no-entry
 *             -Wl,--export=__stack_pointer -Wl,-z,stack-size=65536 contract.c -o contract.wasm */
#define IN(n) __attribute__((import_module("h3"), import_name(#n)))
#define OUT(n) __attribute__((export_name(#n)))
IN(frame) void show(const void *p, int w, int h);
IN(event) int next_event(int *e);
IN(ms) double ms(void);
IN(random) int rnd(void);
IN(sound) int sound(const short *f, int n);
IN(sound_room) int sound_room(void);
IN(open) int f_open(const char *n, int l, int how);
IN(read) int f_read(int f, void *p, int n);
IN(write) int f_write(int f, const void *p, int n);
IN(seek) int f_seek(int f, int to, int from);
IN(size) int f_size(int f);
IN(close) int f_close(int f);
IN(remove) int f_remove(const char *n, int l);
IN(rename) int f_rename(const char *a, int al, const char *b, int bl);
IN(args) int args(char *p, int room);
IN(log) void say(const char *s, int l);
IN(exit) void quit(int code);
IN(leave_frame) void leave(void);

enum { W = 64, H = 48 };
static unsigned px[W * H];
static int frames, good, badn, first_bad, heard, tone, left_depth;
static char buf[4096];
static short snd[2 * 4096];

static int len(const char *s) { int n = 0; while (s[n]) n++; return n; }
static int same(const char *a, const char *b, int n) { for (int i = 0; i < n; i++) if (a[i] != b[i]) return 0; return 1; }
static int check_no;
static void ok(int c) { check_no++; if (c) good++; else { badn++; if (!first_bad) first_bad = check_no; } }
static int openf(const char *n, int how) { return f_open(n, len(n), how); }
static void put(int i, unsigned v) { /* 24 bits a pixel, as red, green, blue bytes */
    px[i] = (v >> 16 & 255) | (v >> 8 & 255) << 8 | (v & 255) << 16;
}

OUT(h3_init) void h3_init(void) {
    /* 1-3: its arguments */
    ok(args(buf, 2) == 14);
    ok(args(buf, sizeof buf) == 14);
    ok(same(buf, "one\0two words\0", 14));
    /* 4-9: a file stored in the pack, any case, in any piece */
    int f = openf("hello.txt", 0);
    ok(f > 0 && f_size(f) == 21);
    ok(f_read(f, buf, 5) == 5 && same(buf, "HOM3 ", 5));
    ok(f_seek(f, 0, 1) == 5 && f_seek(f, -4, 2) == 17 && f_read(f, buf, 100) == 4 && same(buf, "les\n", 4));
    ok(f_read(f, buf, 10) == 0);
    ok(f_seek(f, 22, 0) == -1 && f_seek(f, -1, 0) == -1 && f_write(f, "x", 1) == -1);
    ok(f_close(f) == 0 && f_close(f) == -1 && f_read(f, buf, 1) == -1);
    /* 10-12: one that is packed; one in a folder, asked for as DOS would */
    f = openf("PACKED.TXT", 0);
    ok(f > 0 && f_size(f) == 420 && f_read(f, buf, 4096) == 420 && same(buf + 399, "HOM3 packs its files\n", 21));
    f_close(f);
    f = openf(".\\Deep\\In\\Here.dat", 0);
    ok(f > 0 && f_read(f, buf, 10) == 3 && same(buf, "abc", 3));
    f_close(f);
    ok(openf("game.json", 0) == -1 && openf("../game.json", 0) == -1 && openf("/etc/passwd", 0) == -1 && openf("", 0) == -1);
    /* 13-20: what it saves */
    ok(openf("best.txt", 0) == -1);
    f = openf("best.txt", 1);
    ok(f > 0 && f_write(f, "12345", 5) == 5 && f_seek(f, 1, 0) == 1 && f_write(f, "ab", 2) == 2 && f_close(f) == 0);
    f = openf("best.txt", 0);
    ok(f > 0 && f_size(f) == 5 && f_read(f, buf, 10) == 5 && same(buf, "1ab45", 5));
    f_close(f);
    f = openf("best.txt", 2);
    ok(f > 0 && f_write(f, "6", 1) == 1 && f_close(f) == 0);
    ok(f_rename("best.txt", 8, "slot/one.sav", 12) == 0 && openf("best.txt", 0) == -1);
    f = openf("slot/one.sav", 0);
    ok(f > 0 && f_size(f) == 6);
    f_close(f);
    /* a saved file comes before the pack's own of that name */
    f = openf("hello.txt", 1);
    f_write(f, "mine", 4);
    f_close(f);
    f = openf("hello.txt", 0);
    ok(f_size(f) == 4);
    f_close(f);
    ok(f_remove("hello.txt", 9) == 0 && f_remove("hello.txt", 9) == -1);
    /* 21-22: names it may not save under; a folder that is full */
    ok(openf("../x", 1) == -1 && openf("a+b", 1) == -1 && openf(".hidden", 1) == -1);
    f = openf("big", 1);
    int n = 0;
    while (n < 4000 && f_write(f, buf, 4096) == 4096) n++;
    ok(n == 2048 && f_close(f) == -1 && openf("big", 0) == -1); /* 8 MiB beside a saved file: too much */
    /* 23-25: the clock, chance, sound */
    ok(ms() >= 0 && ms() < 60000);
    { int a = rnd(), b = rnd(), c = rnd(); ok(a != b || b != c); }
    ok(sound_room() == 2205);
    say("contract: asked", 15);
}

__attribute__((noinline)) static int deep(int n) {
    volatile char hold[256];
    hold[n & 255] = (char)n;
    if (n > 40) { leave(); return 0; }
    return deep(n + 1) + hold[n & 255];
}

OUT(h3_frame) void h3_frame(void) {
    int e[4];
    frames++;
    while (next_event(e)) {
        heard++;
        /* the last twelve events, two pixels each and the newest first */
        for (int i = 63; i >= 18; i--) px[i] = px[i - 2];
        put(16, (unsigned)e[0] << 16 | (e[1] & 0xffff));
        put(17, (e[2] & 0xfff) << 12 | (e[3] & 0xfff));
        if (e[0] == 1) {
            if (e[1] == 45) quit(7);             /* x */
            if (e[1] == 38) left_depth = 1;      /* l */
            if (e[1] == 20) __builtin_trap();    /* t */
            if (e[1] == 35) for (volatile int i = 0;; i++) {} /* h */
            if (e[1] == 24) show((void *)0x7ffffff0, 64, 48);  /* o */
            if (e[1] == 49) tone = 1;            /* n */
            if (e[1] == 19) f_read(1 << 20, (void *)0x7ffffff0, 0x7fffffff); /* r: a file that is not */
        }
    }
    put(0, frames & 0xffffff);
    put(1, good);
    put(2, badn);
    put(3, first_bad);
    put(4, heard);
    put(5, (unsigned)ms() & 0xffffff);
    {
        /* the stack is where it was after leaving from deep inside */
        volatile char here;
        put(6, (unsigned)(unsigned long)&here & 0xffffff);
    }
    if (tone) {
        /* 441 Hz at 22050: a square wave of 50 frames, louder on the left */
        int n = sound_room();
        if (n > 4096) n = 4096;
        static int at;
        for (int i = 0; i < n; i++, at++) {
            int v = at % 50 < 25 ? 8000 : -8000;
            snd[2 * i] = (short)v;
            snd[2 * i + 1] = (short)(v / 2);
        }
        put(7, sound(snd, n));
    }
    for (int i = 64; i < W * H; i++) put(i, (unsigned)(i * 2654435761u >> 8));
    show(px, W, H);
    if (left_depth) {
        left_depth = 0;
        deep(0);
    }
}
