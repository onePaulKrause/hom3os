/* The probe: the JavaScript engine runs a script and prints what it logged. */
#include <stdio.h>
#include <string.h>
typedef struct H3 H3;
H3 *hom3js_new(size_t mem_limit);
int hom3js_eval(H3 *h, const char *src, size_t len, const char *name);
const char *hom3js_out(H3 *h);
void hom3js_free(H3 *h);
int main(void) {
    const char *src =
        "let s = 0; for (let i = 1; i <= 100; i++) s += i;"
        "const o = JSON.parse('{\"name\":\"hom3\",\"n\":[1,2,3]}');"
        "console.log('sum', s, o.name, o.n.map(x => x * 2).join(','), [3,1,2].sort().join(''));"
        "Promise.resolve(7).then(v => console.log('promise', v));";
    H3 *h = hom3js_new(64u << 20);
    if (!h) { puts("no runtime"); return 1; }
    int rc = hom3js_eval(h, src, strlen(src), "probe.js");
    fputs(hom3js_out(h), stdout);
    hom3js_free(h);
    return rc ? 1 : 0;
}
