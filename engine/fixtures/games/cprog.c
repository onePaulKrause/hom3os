// A spread of what C compiles to: loops, switches (branch tables), recursion, calls through
// pointers, 64-bit and float arithmetic, memory of every width, struct copies.
typedef unsigned long long u64;
typedef long long i64;
typedef unsigned int u32;
typedef unsigned char u8;

static u8 buf[65536];
double fmin(double a, double b) { return a < b ? a : (b == b ? b : a); }
double fmax(double a, double b) { return a > b ? a : (b == b ? b : a); }
static u32 seed = 12345;
static u32 rnd(void) { seed = seed * 1103515245u + 12345u; return seed >> 8; }

__attribute__((export_name("fib"))) int fib(int n) { return n < 2 ? n : fib(n - 1) + fib(n - 2); }

__attribute__((export_name("loops"))) u64 loops(int n) {
    u64 h = 1469598103934665603ull;
    for (int i = 0; i < n; i++) {
        for (int j = 0; j < 7; j++) {
            h ^= (u64)(i * 31 + j);
            h *= 1099511628211ull;
            if ((h & 15) == 3) continue;
            if ((h & 255) == 7) break;
        }
    }
    return h;
}

static int sw(int x) {
    switch (x & 15) {
    case 0: return 11; case 1: return 22; case 2: return x * 3; case 3: return x ^ 0x55;
    case 4: return -x; case 5: return x << 3; case 6: return x >> 2; case 7: return 99;
    case 9: return x % 7; case 11: return x / 3; case 13: return 1000; default: return x;
    }
}
__attribute__((export_name("switches"))) i64 switches(int n) {
    i64 s = 0;
    for (int i = -n; i < n; i++) s += sw(i) * (i & 3);
    return s;
}

typedef int (*op_t)(int, int);
static int add(int a, int b) { return a + b; }
static int sub(int a, int b) { return a - b; }
static int mul(int a, int b) { return a * b; }
static int dv(int a, int b) { return b ? a / b : 0; }
static op_t ops[4] = { add, sub, mul, dv };
__attribute__((export_name("indirect"))) int indirect(int n) {
    int acc = 7;
    for (int i = 0; i < n; i++) acc = ops[(acc ^ i) & 3](acc, i + 1) & 0xffffff;
    return acc;
}

__attribute__((export_name("i64ops"))) u64 i64ops(u64 a, u64 b) {
    u64 r = a;
    r ^= (a * b) + (a >> 17) - (b << 9);
    r += (b ? a / b : 1) + (b ? a % b : 2);
    r ^= (u64)((i64)a >> 13) + (u64)((i64)b / ((i64)(b | 1)));
    r += __builtin_popcountll(a) + __builtin_clzll(b | 1) + __builtin_ctzll(a | 1ull << 63);
    r = (r << 13) | (r >> 51);
    return r;
}

__attribute__((export_name("floats"))) double floats(int n) {
    double s = 0.0; float f = 1.25f;
    for (int i = 1; i <= n; i++) {
        double x = (double)i * 0.37 - 11.5;
        s += __builtin_sqrt(x * x + 1.0) / (1.0 + i);
        s -= __builtin_floor(x * 0.5) * 1e-3 + __builtin_ceil(x * 0.25) * 2e-3 + __builtin_trunc(-x * 0.125) * 3e-3;
        f = f * 1.0001f + (float)(i % 13) * 0.5f;
        if (f > 1e6f) f = f / 1024.0f;
        s += (double)f * 1e-6;
        s += (double)(int)(x * 3.7) + (double)(unsigned)(i * 2.5) * 1e-4;
        s += __builtin_fmin(x, 0.5) * 1e-5 + __builtin_fmax(x, -0.5) * 1e-5 + __builtin_copysign(1.5, x) * 1e-4;
    }
    return s;
}

__attribute__((export_name("memops"))) u64 memops(int n) {
    for (int i = 0; i < 65536; i++) buf[i] = (u8)rnd();
    u64 h = 0;
    for (int k = 0; k < n; k++) {
        int a = rnd() & 0xffff, b = rnd() & 0xffff, len = rnd() & 255;
        if (a + len > 65536) len = 65536 - a;
        if (b + len > 65536) len = 65536 - b;
        __builtin_memmove(buf + b, buf + a, len);
        __builtin_memset(buf + (rnd() & 0x7fff), (int)rnd(), rnd() & 63);
        u32 at = rnd() & 0xfff8;
        h += *(u8 *)(buf + at) + *(signed char *)(buf + at + 1) * 3 + *(unsigned short *)(buf + at + 2) * 5;
        h += *(short *)(buf + at + 2) * 7 + *(u32 *)(buf + at) * 11ull + *(u64 *)(buf + at) * 13ull;
        *(u32 *)(buf + ((at + 64) & 0xfff8)) = (u32)h;
        *(u64 *)(buf + ((at + 128) & 0xfff8)) = h * 3;
        *(unsigned short *)(buf + ((at + 200) & 0xfff8)) = (unsigned short)h;
    }
    return h;
}

struct S { int a; double b; char c[13]; long long d; };
static struct S arr[64];
static struct S mk(int i) { struct S s = { i, i * 0.5, {0}, (long long)i * 1000000007ll }; s.c[i % 13] = (char)i; return s; }
__attribute__((export_name("structs"))) i64 structs(int n) {
    for (int i = 0; i < 64; i++) arr[i] = mk(i);
    i64 t = 0;
    for (int k = 0; k < n; k++) {
        struct S x = arr[k & 63]; arr[(k * 7) & 63] = x; x.d += k; arr[(k * 3) & 63].b += x.b;
        t += x.a + (i64)x.b + x.c[k % 13] + x.d;
    }
    return t;
}

static int ack(int m, int n) { return m == 0 ? n + 1 : n == 0 ? ack(m - 1, 1) : ack(m - 1, ack(m, n - 1)); }
__attribute__((export_name("deep"))) int deep(int m, int n) { return ack(m, n); }

__attribute__((export_name("conv"))) i64 conv(int n) {
    i64 t = 0;
    for (int i = -n; i < n; i++) {
        float f = (float)i * 1.37f; double d = (double)i * -2.71;
        t += (int)f + (unsigned)(f < 0 ? -f : f) + (i64)d + (long long)(unsigned long long)(d < 0 ? -d : d);
        t += (signed char)i + (short)(i * 300) + (unsigned char)(i * 7);
        t ^= (i64)(float)(i64)(i * 1234567) + (i64)(double)(unsigned)(i * 987654321u);
    }
    return t;
}
