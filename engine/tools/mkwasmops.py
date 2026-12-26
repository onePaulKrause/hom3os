"""Writes t/ops.wasm: one exported function per numeric instruction, floats passed and
returned as their bits (so nothing is changed on the way in or out of JavaScript), and
t/ops.list: each function's name, kinds and the instruction."""
import struct, sys

def uleb(n):
    out = bytearray()
    while True:
        b = n & 0x7f; n >>= 7
        if n: out.append(b | 0x80)
        else: out.append(b); return bytes(out)

def vec(items):
    return uleb(len(items)) + b"".join(items)

I32, I64 = 0x7f, 0x7e
types = []
def tidx(params, results):
    t = (tuple(params), tuple(results))
    if t not in types: types.append(t)
    return types.index(t)

funcs = []  # (name, typeidx, body, info)
def add(name, params, results, code, info):
    funcs.append((name, tidx(params, results), code, info))

G0, G1 = b"\x20\x00", b"\x20\x01"
F32I, I32F, F64I, I64F = b"\xbe", b"\xbc", b"\xbf", b"\xbd"

def op(o):
    return bytes([o]) if o < 0x100 else b"\xfc" + uleb(o - 0x100)

# i32
for o in [0x45, 0x67, 0x68, 0x69, 0xc0, 0xc1]:
    add("u%x" % o, [I32], [I32], G0 + op(o), "i32 i32 int")
for o in list(range(0x46, 0x50)) + list(range(0x6a, 0x79)):
    add("b%x" % o, [I32, I32], [I32], G0 + G1 + op(o), "i32,i32 i32 int")
# i64
for o in [0x79, 0x7a, 0x7b, 0xc2, 0xc3, 0xc4]:
    add("u%x" % o, [I64], [I64], G0 + op(o), "i64 i64 int")
for o in [0x50, 0xa7]:
    add("u%x" % o, [I64], [I32], G0 + op(o), "i64 i32 int")
for o in range(0x7c, 0x8b):
    add("b%x" % o, [I64, I64], [I64], G0 + G1 + op(o), "i64,i64 i64 int")
for o in range(0x51, 0x5b):
    add("b%x" % o, [I64, I64], [I32], G0 + G1 + op(o), "i64,i64 i32 int")
# f32 (bits in i32)
for o in range(0x8b, 0x92):
    add("u%x" % o, [I32], [I32], G0 + F32I + op(o) + I32F, "f32 f32 " + ("bits" if o in (0x8b, 0x8c) else "float"))
for o in range(0x92, 0x99):
    add("b%x" % o, [I32, I32], [I32], G0 + F32I + G1 + F32I + op(o) + I32F, "f32,f32 f32 " + ("bits" if o == 0x98 else "float"))
for o in range(0x5b, 0x61):
    add("b%x" % o, [I32, I32], [I32], G0 + F32I + G1 + F32I + op(o), "f32,f32 i32 int")
# f64 (bits in i64)
for o in range(0x99, 0xa0):
    add("u%x" % o, [I64], [I64], G0 + F64I + op(o) + I64F, "f64 f64 " + ("bits" if o in (0x99, 0x9a) else "float"))
for o in range(0xa0, 0xa7):
    add("b%x" % o, [I64, I64], [I64], G0 + F64I + G1 + F64I + op(o) + I64F, "f64,f64 f64 " + ("bits" if o == 0xa6 else "float"))
for o in range(0x61, 0x67):
    add("b%x" % o, [I64, I64], [I32], G0 + F64I + G1 + F64I + op(o), "f64,f64 i32 int")
# conversions
conv = [
    (0xa8, "f32", "i32"), (0xa9, "f32", "i32"), (0xaa, "f64", "i32"), (0xab, "f64", "i32"),
    (0xac, "i32", "i64"), (0xad, "i32", "i64"), (0xae, "f32", "i64"), (0xaf, "f32", "i64"),
    (0xb0, "f64", "i64"), (0xb1, "f64", "i64"), (0xb2, "i32", "f32"), (0xb3, "i32", "f32"),
    (0xb4, "i64", "f32"), (0xb5, "i64", "f32"), (0xb6, "f64", "f32"), (0xb7, "i32", "f64"),
    (0xb8, "i32", "f64"), (0xb9, "i64", "f64"), (0xba, "i64", "f64"), (0xbb, "f32", "f64"),
    (0x100, "f32", "i32"), (0x101, "f32", "i32"), (0x102, "f64", "i32"), (0x103, "f64", "i32"),
    (0x104, "f32", "i64"), (0x105, "f32", "i64"), (0x106, "f64", "i64"), (0x107, "f64", "i64"),
]
carrier = {"i32": I32, "f32": I32, "i64": I64, "f64": I64}
for o, a, r in conv:
    pre = G0 + (F32I if a == "f32" else F64I if a == "f64" else b"")
    post = I32F if r == "f32" else I64F if r == "f64" else b""
    kind = "float" if r in ("f32", "f64") else "int"
    add("c%x" % o, [carrier[a]], [carrier[r]], pre + op(o) + post, "%s %s %s" % (a, r, kind))

typesec = vec([b"\x60" + vec([bytes([p]) for p in ps]) + vec([bytes([r]) for r in rs]) for ps, rs in types])
funcsec = vec([uleb(t) for _, t, _, _ in funcs])
exports = vec([uleb(len(n)) + n.encode() + b"\x00" + uleb(i) for i, (n, _, _, _) in enumerate(funcs)])
code = vec([uleb(len(b"\x00" + c + b"\x0b")) + b"\x00" + c + b"\x0b" for _, _, c, _ in funcs])
def sec(i, b): return bytes([i]) + uleb(len(b)) + b
mod = b"\0asm\1\0\0\0" + sec(1, typesec) + sec(3, funcsec) + sec(7, exports) + sec(10, code)
open(sys.argv[1] + "/ops.wasm", "wb").write(mod)
with open(sys.argv[1] + "/ops.list", "w") as f:
    for n, _, _, info in funcs:
        f.write("%s %s\n" % (n, info))
print(len(funcs), "functions,", len(mod), "bytes")
