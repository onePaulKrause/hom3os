/* HOM3 engine: the JavaScript engine's door (QuickJS, MIT). A small stable C surface the
   engine calls, written only against QuickJS's long-standing public API, so the engine's
   Rust side never depends on QuickJS's inline functions or value layout. One call goes the
   other way: a script's __h3_host(words, bytes) reaches the engine (its sound: a line of
   words and, where sound itself crosses, a block of bytes), and a string or bytes come back. */
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include "quickjs.h"

typedef struct H3 {
    JSRuntime *rt;
    JSContext *ctx;
    char *out;      /* what the script printed (console.log), and its last error */
    size_t n, cap;
    long long deadline; /* ms on the monotonic clock: a script still running then is stopped */
    /* promises rejected with nobody listening yet (each with its reason), told to the page
       once the turn's pending work is done and still nobody listens */
    JSValue rej_p[32], rej_r[32];
    int rej_n;
    /* the engine's side of __h3_host: the words, the bytes beside them (or none); what it
       answers stays the engine's until the next call. kind: 0 a string, 1 bytes. */
    const char *(*host)(void *opaque, const char *cmd, size_t cmd_len, const unsigned char *data, size_t data_len, size_t *out_len, int *out_kind);
    void *host_opaque;
} H3;

static long long h3_now_ms(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (long long)ts.tv_sec * 1000 + ts.tv_nsec / 1000000;
}

/* A page's script that never returns (a loop with no end) must not hold the engine: QuickJS
   asks this now and then while running, and stops the script past its deadline. */
static int h3_interrupt(JSRuntime *rt, void *opaque) {
    H3 *h = opaque;
    (void)rt;
    return h->deadline && h3_now_ms() > h->deadline;
}

static void h3_put(H3 *h, const char *s, size_t len) {
    if (h->n + len + 2 > h->cap) {
        size_t cap = (h->cap ? h->cap * 2 : 4096);
        while (cap < h->n + len + 2) cap *= 2;
        if (cap > (1u << 20)) return; /* a megabyte of output is enough */
        char *p = realloc(h->out, cap);
        if (!p) return;
        h->out = p;
        h->cap = cap;
    }
    memcpy(h->out + h->n, s, len);
    h->n += len;
    h->out[h->n] = 0;
}

static JSValue h3_log(JSContext *ctx, JSValueConst this_val, int argc, JSValueConst *argv) {
    H3 *h = JS_GetContextOpaque(ctx);
    (void)this_val;
    for (int i = 0; i < argc; i++) {
        const char *s = JS_ToCString(ctx, argv[i]);
        if (s) {
            if (i) h3_put(h, " ", 1);
            h3_put(h, s, strlen(s));
            JS_FreeCString(ctx, s);
        }
    }
    h3_put(h, "\n", 1);
    return JS_UNDEFINED;
}

/* __h3_host(words [, bytes]): the bytes are an ArrayBuffer or a view on one (a Float32Array of
   samples, a Uint8Array of a file); the answer is a string, an ArrayBuffer, or undefined. */
static JSValue h3_host(JSContext *ctx, JSValueConst this_val, int argc, JSValueConst *argv) {
    H3 *h = JS_GetContextOpaque(ctx);
    (void)this_val;
    if (!h->host || argc < 1) return JS_UNDEFINED;
    size_t n = 0;
    const char *cmd = JS_ToCStringLen(ctx, &n, argv[0]);
    if (!cmd) return JS_EXCEPTION;
    const unsigned char *data = NULL;
    size_t dn = 0;
    JSValue held = JS_UNDEFINED;
    if (argc > 1 && JS_IsObject(argv[1])) {
        size_t sz = 0;
        if (JS_IsArrayBuffer(argv[1])) {
            unsigned char *p = JS_GetArrayBuffer(ctx, &sz, argv[1]);
            if (p) { data = p; dn = sz; }
        } else {
            size_t off = 0, len = 0, bpe = 0;
            held = JS_GetTypedArrayBuffer(ctx, argv[1], &off, &len, &bpe);
            if (JS_IsException(held)) {
                JS_FreeValue(ctx, JS_GetException(ctx));
                held = JS_UNDEFINED;
            } else {
                unsigned char *p = JS_GetArrayBuffer(ctx, &sz, held);
                if (p && off <= sz && len <= sz - off) { data = p + off; dn = len; }
            }
        }
    }
    size_t on = 0;
    int kind = 0;
    const char *r = h->host(h->host_opaque, cmd, n, data, dn, &on, &kind);
    JS_FreeCString(ctx, cmd);
    JS_FreeValue(ctx, held);
    if (!r) return JS_UNDEFINED;
    return kind == 1 ? JS_NewArrayBufferCopy(ctx, (const unsigned char *)r, on) : JS_NewStringLen(ctx, r, on);
}

/* The engine gives its side of __h3_host (once, before any script runs). */
void hom3js_set_host(H3 *h, const char *(*host)(void *, const char *, size_t, const unsigned char *, size_t, size_t *, int *), void *opaque) {
    h->host = host;
    h->host_opaque = opaque;
    JSValue g = JS_GetGlobalObject(h->ctx);
    JS_SetPropertyStr(h->ctx, g, "__h3_host", JS_NewCFunction(h->ctx, h3_host, "__h3_host", 2));
    JS_FreeValue(h->ctx, g);
}

/* QuickJS tells of each promise rejected with no handler, and again when one is attached later. */
static void h3_reject(JSContext *ctx, JSValueConst promise, JSValueConst reason, JS_BOOL is_handled, void *opaque) {
    H3 *h = opaque;
    if (!is_handled) {
        if (h->rej_n < 32) {
            h->rej_p[h->rej_n] = JS_DupValue(ctx, promise);
            h->rej_r[h->rej_n] = JS_DupValue(ctx, reason);
            h->rej_n++;
        }
        return;
    }
    for (int i = 0; i < h->rej_n; i++) {
        if (JS_VALUE_GET_PTR(h->rej_p[i]) == JS_VALUE_GET_PTR(promise)) {
            JS_FreeValue(ctx, h->rej_p[i]);
            JS_FreeValue(ctx, h->rej_r[i]);
            h->rej_n--;
            h->rej_p[i] = h->rej_p[h->rej_n];
            h->rej_r[i] = h->rej_r[h->rej_n];
            break;
        }
    }
}

/* The turn's pending work (promises and their callbacks, as a page's event loop runs them), then
   every promise still rejected with nobody listening goes to the page's __h3_unhandled(reason,
   promise): the page hears "unhandledrejection" and the log names it. */
static void h3_settle(H3 *h) {
    JSContext *c;
    for (int round = 0; round < 4; round++) {
        for (int i = 0; i < 10000 && JS_ExecutePendingJob(h->rt, &c) > 0; i++) {}
        if (h->rej_n == 0) return;
        JSValue ps[32], rs[32];
        int n = h->rej_n;
        memcpy(ps, h->rej_p, sizeof(JSValue) * n);
        memcpy(rs, h->rej_r, sizeof(JSValue) * n);
        h->rej_n = 0;
        JSValue g = JS_GetGlobalObject(h->ctx);
        JSValue f = JS_GetPropertyStr(h->ctx, g, "__h3_unhandled");
        for (int i = 0; i < n; i++) {
            if (JS_IsFunction(h->ctx, f)) {
                JSValue args[2] = { rs[i], ps[i] };
                JSValue v = JS_Call(h->ctx, f, g, 2, args);
                if (JS_IsException(v)) JS_FreeValue(h->ctx, JS_GetException(h->ctx));
                JS_FreeValue(h->ctx, v);
            } else {
                const char *t = JS_ToCString(h->ctx, rs[i]);
                h3_put(h, "error: unhandled promise rejection: ", 36);
                if (t) { h3_put(h, t, strlen(t)); JS_FreeCString(h->ctx, t); }
                h3_put(h, "\n", 1);
            }
            JS_FreeValue(h->ctx, ps[i]);
            JS_FreeValue(h->ctx, rs[i]);
        }
        JS_FreeValue(h->ctx, f);
        JS_FreeValue(h->ctx, g);
    }
}

H3 *hom3js_new(size_t mem_limit) {
    H3 *h = calloc(1, sizeof(H3));
    if (!h) return NULL;
    h->rt = JS_NewRuntime();
    if (!h->rt) { free(h); return NULL; }
    if (mem_limit) JS_SetMemoryLimit(h->rt, mem_limit);
    h->ctx = JS_NewContext(h->rt);
    if (!h->ctx) { JS_FreeRuntime(h->rt); free(h); return NULL; }
    JS_SetContextOpaque(h->ctx, h);
    JS_SetInterruptHandler(h->rt, h3_interrupt, h);
    JS_SetHostPromiseRejectionTracker(h->rt, h3_reject, h);
    JSValue g = JS_GetGlobalObject(h->ctx);
    JSValue con = JS_NewObject(h->ctx);
    JS_SetPropertyStr(h->ctx, con, "log", JS_NewCFunction(h->ctx, h3_log, "log", 1));
    JS_SetPropertyStr(h->ctx, con, "error", JS_NewCFunction(h->ctx, h3_log, "error", 1));
    JS_SetPropertyStr(h->ctx, con, "warn", JS_NewCFunction(h->ctx, h3_log, "warn", 1));
    JS_SetPropertyStr(h->ctx, g, "console", con);
    JS_FreeValue(h->ctx, g);
    return h;
}

/* Runs a script; 0 when it ran, -1 when it threw (the error is in the output). */
int hom3js_eval(H3 *h, const char *src, size_t len, const char *name) {
    h->deadline = h3_now_ms() + 5000;
    JSValue v = JS_Eval(h->ctx, src, len, name ? name : "<script>", JS_EVAL_TYPE_GLOBAL);
    int rc = 0;
    if (JS_IsException(v)) {
        JSValue e = JS_GetException(h->ctx);
        const char *s = JS_ToCString(h->ctx, e);
        h3_put(h, "error: ", 7);
        if (s) { h3_put(h, s, strlen(s)); JS_FreeCString(h->ctx, s); }
        h3_put(h, "\n", 1);
        JS_FreeValue(h->ctx, e);
        rc = -1;
    }
    JS_FreeValue(h->ctx, v);
    h3_settle(h);
    return rc;
}

/* Calls the global function `fname` with one string argument; returns its result as a string
   (valid until the next call), or NULL when it threw or is not a function (the error is in the
   output). Promises it started run before it returns. */
static char *h3_ret = NULL;
const char *hom3js_call(H3 *h, const char *fname, const char *arg, size_t len) {
    h->deadline = h3_now_ms() + 3000;
    JSValue g = JS_GetGlobalObject(h->ctx);
    JSValue f = JS_GetPropertyStr(h->ctx, g, fname);
    const char *res = NULL;
    if (JS_IsFunction(h->ctx, f)) {
        JSValue a = JS_NewStringLen(h->ctx, arg ? arg : "", arg ? len : 0);
        JSValue v = JS_Call(h->ctx, f, g, 1, &a);
        JS_FreeValue(h->ctx, a);
        if (JS_IsException(v)) {
            JSValue e = JS_GetException(h->ctx);
            const char *s = JS_ToCString(h->ctx, e);
            h3_put(h, "error: ", 7);
            if (s) { h3_put(h, s, strlen(s)); JS_FreeCString(h->ctx, s); }
            h3_put(h, "\n", 1);
            JS_FreeValue(h->ctx, e);
        } else {
            size_t n = 0;
            const char *s = JS_ToCStringLen(h->ctx, &n, v);
            if (s) {
                char *copy = malloc(n + 1);
                if (copy) {
                    memcpy(copy, s, n);
                    copy[n] = 0;
                    free(h3_ret);
                    h3_ret = copy;
                    res = h3_ret;
                }
                JS_FreeCString(h->ctx, s);
            }
        }
        JS_FreeValue(h->ctx, v);
    } else {
        h3_put(h, "error: no function ", 19);
        h3_put(h, fname, strlen(fname));
        h3_put(h, "\n", 1);
    }
    JS_FreeValue(h->ctx, f);
    JS_FreeValue(h->ctx, g);
    h3_settle(h);
    return res;
}

/* The output so far, then forgotten (what a game logged since it was last asked). */
const char *hom3js_take_out(H3 *h) {
    static char *taken = NULL;
    free(taken);
    taken = NULL;
    if (h->out && h->n) {
        taken = h->out;
        h->out = NULL;
        h->n = h->cap = 0;
        return taken;
    }
    return "";
}

const char *hom3js_out(H3 *h) { return h->out ? h->out : ""; }

void hom3js_free(H3 *h) {
    if (!h) return;
    for (int i = 0; i < h->rej_n; i++) {
        JS_FreeValue(h->ctx, h->rej_p[i]);
        JS_FreeValue(h->ctx, h->rej_r[i]);
    }
    h->rej_n = 0;
    JS_FreeContext(h->ctx);
    JS_FreeRuntime(h->rt);
    free(h->out);
    free(h);
}
