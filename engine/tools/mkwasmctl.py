"""t/ctl.wasm: control flow with values on the stack (what branch adjustment must get right),
multiple values, dead code, globals, tables, memory growth and the traps."""
import sys
def uleb(n):
    out = bytearray()
    while True:
        b = n & 0x7f; n >>= 7
        if n: out.append(b | 0x80)
        else: out.append(b); return bytes(out)
def sleb(n):
    out = bytearray()
    while True:
        b = n & 0x7f; n >>= 7
        if (n == 0 and not b & 0x40) or (n == -1 and b & 0x40): out.append(b); return bytes(out)
        out.append(b | 0x80)
def vec(xs): return uleb(len(xs)) + b"".join(xs)
I32, I64, F64 = 0x7f, 0x7e, 0x7c
types = []
def t(ps, rs):
    k = (tuple(ps), tuple(rs))
    if k not in types: types.append(k)
    return types.index(k)
def c(v): return b"\x41" + sleb(v)          # i32.const
def g(i): return b"\x20" + uleb(i)          # local.get
def s(i): return b"\x21" + uleb(i)
def tee(i): return b"\x22" + uleb(i)
ADD, SUB, MUL = b"\x6a", b"\x6b", b"\x6c"
END, DROP, SEL = b"\x0b", b"\x1a", b"\x1b"
def blk(bt, body): return b"\x02" + bt + body + END
def loop(bt, body): return b"\x03" + bt + body + END
def iff(bt, th, el=None): return b"\x04" + bt + th + ((b"\x05" + el) if el is not None else b"") + END
def br(d): return b"\x0c" + uleb(d)
def brif(d): return b"\x0d" + uleb(d)
def brt(ds, dflt): return b"\x0e" + vec([uleb(x) for x in ds]) + uleb(dflt)
E, R32 = b"\x40", bytes([I32])
funcs = []
def fn(name, ps, rs, body, locals_=()):
    funcs.append((name, t(ps, rs), body, locals_))
# a block giving a value, its branch leaving extra values behind (the branch must drop them)
fn("br_drop", [I32], [I32], blk(R32, c(1) + c(2) + c(3) + g(0) + brif(0) + DROP + DROP + DROP + c(40)) + c(5) + ADD)
# nested blocks, a branch out of two with a value over others
fn("br_nest", [I32], [I32], blk(R32, c(100) + blk(R32, c(7) + c(8) + g(0) + c(10) + MUL + br(1)) + ADD) + c(1) + ADD)
# a branch table carrying a value to each of four places
fn("br_tab", [I32], [I32],
   blk(R32, blk(R32, blk(R32, blk(R32, c(11) + c(99) + c(98) + DROP + DROP + g(0) + brt([0, 1, 2], 3)) + c(1) + ADD + br(2)) + c(2) + ADD + br(1)) + c(3) + ADD) + c(1000) + ADD)
# a loop counting down, its value kept across the back branch in a local
fn("loop_sum", [I32], [I32], loop(E, g(0) + g(1) + ADD + s(1) + g(0) + c(1) + SUB + tee(0) + brif(0)) + g(1), [(1, I32)])
# if/else giving values; select
fn("ifelse", [I32], [I32], g(0) + iff(R32, c(10) + g(0) + MUL, c(-3)) + c(1) + c(2) + g(0) + SEL + ADD)
# multiple values: a block of type (i32 i32) -> (i32 i32), a loop with a parameter
T2 = t([I32, I32], [I32, I32])
T1 = t([I32], [I32])
fn("multi", [I32], [I32], g(0) + c(3) + b"\x02" + sleb(T2) + ADD + c(2) + END + ADD)
fn("loop_param", [I32], [I32], c(0) + b"\x03" + sleb(T1) + c(1) + ADD + tee(1) + g(1) + g(0) + b"\x49" + brif(0) + END, [(1, I32)])
# a branch carrying two values out of a block with junk beneath them
fn("multi_br", [I32], [I32], c(100) + c(9) + b"\x02" + sleb(t([I32], [I32, I32])) + c(5) + c(6) + c(7) + g(0) + brif(0) + DROP + DROP + END + ADD + ADD)
# dead code after br: anything goes there
fn("dead", [I32], [I32], blk(R32, g(0) + br(0) + ADD + MUL + b"\x45" + DROP + c(1) + b"\x1a" + ADD) + c(2) + MUL)
# return from deep inside with extra values
fn("ret_deep", [I32], [I32], blk(E, blk(E, c(1) + c(2) + c(3) + g(0) + b"\x0f")) + c(-1))
# globals and the table, an indirect call of the right and the wrong type
fn("glob", [I32], [I32], b"\x23\x00" + g(0) + ADD + b"\x24\x00" + b"\x23\x00")
fn("callind", [I32], [I32], c(21) + g(0) + b"\x11" + uleb(T1) + b"\x00")
fn("dbl", [I32], [I32], g(0) + c(2) + MUL)
fn("neg", [I32], [I32], c(0) + g(0) + SUB)
fn("noarg", [], [I32], c(77))
fn("grow", [I32], [I32], g(0) + b"\x40\x00" + b"\x3f\x00" + c(16) + b"\x74" + ADD)
fn("load", [I32], [I32], g(0) + b"\x28\x02\x00")
fn("store", [I32], [I32], g(0) + c(0x12345678) + b"\x36\x02\x00" + g(0) + b"\x2d\x00\x01")
fn("unreach", [I32], [I32], g(0) + iff(E, b"\x00") + c(5))
fn("rec", [I32], [I32], g(0) + b"\x10" + uleb(len(funcs) - 1 + 1) + c(1) + ADD)  # calls itself forever
fn("fill", [I32], [I32], g(0) + c(0xab) + c(16) + b"\xfc\x0b\x00" + c(5) + c(3) + c(8) + b"\xfc\x0a\x00\x00" + g(0) + b"\x28\x02\x00")
fn("datainit", [I32], [I32], g(0) + c(1) + c(4) + b"\xfc\x08\x00\x00" + g(0) + b"\x28\x02\x00")
# fix the self-call's index
names = [f[0] for f in funcs]
ri = names.index("rec")
funcs[ri] = ("rec", funcs[ri][1], g(0) + b"\x10" + uleb(ri) + c(1) + ADD, ())
tsec = vec([b"\x60" + vec([bytes([p]) for p in ps]) + vec([bytes([r]) for r in rs]) for ps, rs in types])
fsec = vec([uleb(f[1]) for f in funcs])
tab = vec([b"\x70\x00" + uleb(4)])
mem = vec([b"\x01" + uleb(1) + uleb(4)])
glob = vec([bytes([I32]) + b"\x01" + c(1000) + END])
exp = vec([uleb(len(n)) + n.encode() + b"\x00" + uleb(i) for i, n in enumerate(names)])
ids = [names.index(x) for x in ("dbl", "neg", "noarg")]
elem = vec([b"\x00" + c(0) + END + vec([uleb(i) for i in ids])])
data = vec([b"\x00" + c(64) + END + uleb(4) + b"HOM3", b"\x01" + uleb(8) + b"abcdefgh"])
code = vec([uleb(len(vec([uleb(n) + bytes([ty]) for n, ty in loc]) + body + END)) + vec([uleb(n) + bytes([ty]) for n, ty in loc]) + body + END for _, _, body, loc in funcs])
def sec(i, b): return bytes([i]) + uleb(len(b)) + b
m = b"\0asm\1\0\0\0" + sec(1, tsec) + sec(3, fsec) + sec(4, tab) + sec(5, mem) + sec(6, glob) + sec(7, exp) + sec(9, elem) + sec(12, uleb(2)) + sec(10, code) + sec(11, data)
open(sys.argv[1] + "/ctl.wasm", "wb").write(m)
print(len(funcs), "functions")
