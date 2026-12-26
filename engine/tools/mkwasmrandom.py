"""Random valid modules, to hold the interpreter to V8: mkrandom.py SEED OUT.wasm
Functions f0..fN of random types, each a tangle of what a compiler (or a person) may write:
values left on the stack while locals change under them, constants on either side, blocks that
give values, branches out of loops with values, tables of branches, calls, loads and stores of
every width, bulk memory. Loops are counted, so every run ends."""
import random, struct, sys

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
def vec(items): return uleb(len(items)) + b"".join(items)
I, L, F, D = 0x7f, 0x7e, 0x7d, 0x7c
NUM = [I, L, F, D]
R = None
I32E = [0, 1, 2, 3, 4, 5, 7, 8, 15, 16, 31, 32, 63, 255, 256, 4032, 65535, 65536, 0x7fffffff, -1, -2, -5, -16, -65536, -0x80000000, 12345678]
I64E = I32E + [0x7fffffffffffffff, -0x8000000000000000, 0x100000000, 0xffffffff, 0x123456789abcdef]
FE = [0.0, -0.0, 1.0, -1.0, 0.5, 2.5, -3.5, 1e10, -1e10, 1e-3, 65536.0, 123.456]
def const(t):
    if t == I: return b"\x41" + sleb(R.choice(I32E) if R.random() < .8 else R.randrange(-2**31, 2**31))
    if t == L: return b"\x42" + sleb(R.choice(I64E) if R.random() < .8 else R.randrange(-2**63, 2**63))
    if t == F: return b"\x43" + struct.pack("<f", R.choice(FE))
    return b"\x44" + struct.pack("<d", R.choice(FE))
IBIN = [0x6a, 0x6b, 0x6c, 0x71, 0x72, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78]
LBIN = [x + 0x12 for x in IBIN]
# (no copysign: which sign a NaN has is left open by the standard, and it would show)
FBIN = [0x92, 0x93, 0x94, 0x95, 0x96, 0x97]
DBIN = [0xa0, 0xa1, 0xa2, 0xa3, 0xa4, 0xa5]
BIN = {I: IBIN, L: LBIN, F: FBIN, D: DBIN}
UN = {I: [0x67, 0x68, 0x69, 0xc0, 0xc1], L: [0x79, 0x7a, 0x7b, 0xc2, 0xc3, 0xc4], F: [0x8b, 0x8c, 0x8d, 0x8e, 0x8f, 0x90, 0x91], D: [0x99, 0x9a, 0x9b, 0x9c, 0x9d, 0x9e, 0x9f]}
CMP = {I: list(range(0x46, 0x50)), L: list(range(0x51, 0x5b)), F: list(range(0x5b, 0x61)), D: list(range(0x61, 0x67))}
CONV = {I: [(L, b"\xa7"), (F, b"\xfc\x00"), (F, b"\xfc\x01"), (D, b"\xfc\x02"), (D, b"\xfc\x03"), (F, b"\xbc")],
        L: [(I, b"\xac"), (I, b"\xad"), (F, b"\xfc\x04"), (D, b"\xfc\x06"), (D, b"\xfc\x07"), (D, b"\xbd")],
        F: [(I, b"\xb2"), (I, b"\xb3"), (L, b"\xb4"), (L, b"\xb5"), (D, b"\xb6")],
        D: [(I, b"\xb7"), (I, b"\xb8"), (L, b"\xb9"), (L, b"\xba"), (F, b"\xbb")]}
LOAD = {I: [(0x28, 2), (0x2c, 0), (0x2d, 0), (0x2e, 1), (0x2f, 1)], L: [(0x29, 3), (0x30, 0), (0x31, 0), (0x32, 1), (0x33, 1), (0x34, 2), (0x35, 2)], F: [(0x2a, 2)], D: [(0x2b, 3)]}
STORE = {I: [(0x36, 2), (0x3a, 0), (0x3b, 1)], L: [(0x37, 3), (0x3c, 0), (0x3d, 1), (0x3e, 2)], F: [(0x38, 2)], D: [(0x39, 3)]}
MASK = 0xfff
class Fn:
    def __init__(self, idx, types, sigs, tabn):
        self.params = [R.choice(NUM) for _ in range(R.randrange(0, 5))]
        self.res = [R.choice(NUM) for _ in range(R.choice([1, 1, 1, 1, 0, 2, 3]))]
        self.locals = list(self.params) + [R.choice(NUM) for _ in range(R.randrange(2, 9))]
        self.sigs, self.idx, self.types, self.tabn = sigs, idx, types, tabn
        self.tmp = {F: len(self.locals), D: len(self.locals) + 1}
        self.locals += [F, D]
        self.counters = [self.tmp[F], self.tmp[D]]
        self.labels = [self.res]   # what a branch to each open block carries, outermost first
        self.budget = R.randrange(40, 400)
    def local(self, t):
        c = [i for i, x in enumerate(self.locals) if x == t and i not in self.counters]
        return R.choice(c) if c else None
    def tidx(self, p, r):
        k = (tuple(p), tuple(r))
        if k not in self.types: self.types.append(k)
        return self.types.index(k)
    def real(self, t, e):
        """a float that is not a NaN: a NaN's own bits are left open by the standard"""
        if t not in (F, D): return e
        l = uleb(self.tmp[t])
        return e + b"\x22" + l + (b"\x43\0\0\0\0" if t == F else b"\x44" + b"\0" * 8) + b"\x20" + l + b"\x20" + l + (b"\x5b" if t == F else b"\x61") + b"\x1b"
    def btype(self, p, r):
        if not p and not r: return b"\x40"
        if not p and len(r) == 1: return bytes([r[0]])
        return sleb(self.tidx(p, r))
    def addr(self, d):
        a = self.expr(I, d - 1)
        k = R.random()
        if k < .5: return a + b"\x41" + sleb(MASK) + b"\x71"
        if k < .7: return b"\x41" + sleb(MASK) + a + b"\x71"
        # base plus an index, as arrays are read
        return b"\x41" + sleb(R.randrange(0, 2048)) + a + b"\x41" + sleb(R.choice([15, 63, 255, 1023])) + b"\x71" + b"\x41" + sleb(R.choice([0, 1, 2])) + b"\x74" + (b"\x6a" if R.random() < .7 else b"\x72")
    def memarg(self, al): return uleb(R.randrange(0, al + 1)) + uleb(R.choice([0, 0, 0, 1, 4, 100, 4096]))
    def between(self, d):
        """something that happens while values wait on the stack"""
        return self.stmt(d - 1) if R.random() < .18 and d > 0 else b""
    def expr(self, t, d):
        self.budget -= 1
        if d <= 0 or self.budget < 0:
            l = self.local(t)
            return b"\x20" + uleb(l) if l is not None and R.random() < .65 else const(t)
        if d > 1 and R.random() < .12 and t in (I, F):
            r = self.shaped(t, d)
            if r: return r
        k = R.random()
        if k < .16:
            l = self.local(t)
            if l is not None: return b"\x20" + uleb(l)
            return const(t)
        if k < .23: return const(t)
        if k < .50:
            a, b = self.expr(t, d - 1), self.expr(t, d - 1)
            if R.random() < .2: a = const(t)
            elif R.random() < .3: b = const(t)
            return a + self.between(d) + b + bytes([R.choice(BIN[t])])
        if k < .56: return self.expr(t, d - 1) + bytes([R.choice(UN[t])])
        if k < .62 and t == I:
            u = R.choice(NUM)
            if R.random() < .2: return self.expr(R.choice([I, L]) , d - 1) + b"" if False else self.expr(I, d - 1) + b"\x45"
            return self.expr(u, d - 1) + self.between(d) + self.expr(u, d - 1) + bytes([R.choice(CMP[u])])
        if k < .68:
            u, op = R.choice(CONV[t])
            e = self.expr(u, d - 1)
            return (self.real(u, e) if op in (b"\xbc", b"\xbd") else e) + op
        if k < .76:
            op, al = R.choice(LOAD[t]); return self.addr(d) + bytes([op]) + self.memarg(al)
        if k < .80:
            return self.expr(t, d - 1) + self.expr(t, d - 1) + self.expr(I, d - 1) + (b"\x1b" if R.random() < .7 else b"\x1c\x01" + bytes([t]))
        if k < .85:
            l = self.local(t)
            if l is not None: return self.expr(t, d - 1) + b"\x22" + uleb(l)
            return const(t)
        if k < .90:
            c = self.expr(I, d - 1); self.labels.append([t])
            r = c + b"\x04" + self.btype([], [t]) + self.stmts(d - 1, 2) + self.expr(t, d - 1) + b"\x05" + self.stmts(d - 1, 2) + self.expr(t, d - 1) + b"\x0b"
            self.labels.pop(); return r
        if k < .95:
            self.labels.append([t])
            r = b"\x02" + self.btype([], [t]) + self.stmts(d - 1, 2) + self.expr(t, d - 1) + self.expr(I, d - 1) + b"\x0d\x00" + self.stmts(d - 1, 1)
            if R.random() < .5: r += b"\x1a" + self.expr(t, d - 1)
            r += b"\x0b"; self.labels.pop(); return r
        if k < .97: return b"\x23" + uleb({I: 0, L: 1, F: 2, D: 3}[t])
        c = [i for i, (p, r) in enumerate(self.sigs) if r == [t]]
        if c:
            i = R.choice(c)
            return b"".join(self.expr(p, d - 2) for p in self.sigs[i][0]) + b"\x10" + uleb(i)
        return self.expr(t, d - 1)
    def shaped(self, t, d):
        """the shapes of array reading and of sums of products, as C compilers write them"""
        get = lambda l: b"\x20" + uleb(l)
        if t == F:
            a, b, c = self.local(F), self.local(F), self.local(F)
            if a is None: return b""
            m = (get(b) + get(c) if R.random() < .6 else self.expr(F, d - 2) + get(c)) + b"\x94"
            x = get(a) if R.random() < .6 else self.expr(F, d - 2)
            return (x + m if R.random() < .6 else m + x) + b"\x92"
        p, q = self.local(I), self.local(I)
        if p is None or p == q: return b""
        small = lambda l: b"\x41" + sleb(R.randrange(0, 3000)) + b"\x21" + uleb(l) if R.random() < .9 else b""
        idx = self.expr(I, d - 2) + (b"\x41" + sleb(R.randrange(0, 12)) + b"\x76" if R.random() < .5 else b"") + b"\x41" + sleb(R.choice([63, 255, 1000])) + b"\x71"
        set_ = small(p) + small(q)
        op, al = R.choice(LOAD[I])
        k = R.random()
        if k < .4:
            inner = (get(q) + idx if R.random() < .5 else idx + get(q)) + b"\x6a\x2d\x00\x00"
            return set_ + (get(p) + inner if R.random() < .5 else inner + get(p)) + b"\x6a" + (b"\x2d\x00\x00" if R.random() < .7 else bytes([op]) + self.memarg(al))
        if k < .7:
            sh = idx + b"\x41" + sleb(R.choice([0, 1, 2, 3])) + b"\x74"
            return set_ + (get(p) + sh if R.random() < .6 else sh + get(p)) + b"\x6a" + (bytes([op]) + self.memarg(al) if R.random() < .8 else b"")
        return set_ + (get(p) + idx if R.random() < .5 else idx + get(p)) + b"\x6a" + bytes([op]) + self.memarg(al)
    def give(self, want, d):
        return b"".join(self.expr(t, d) for t in want)
    def branch(self, d):
        n = R.randrange(len(self.labels)); want = self.labels[len(self.labels) - 1 - n]
        return n, want
    def stmts(self, d, most): return b"".join(self.stmt(d) for _ in range(R.randrange(0, most + 1)))
    def stmt(self, d):
        self.budget -= 1
        if self.budget < 0: return b""
        k = R.random()
        if d <= 0 or k < .35:
            t = R.choice(NUM); l = self.local(t)
            if l is None: return b"\x01"
            return self.expr(t, max(d, 1)) + b"\x21" + uleb(l)
        if k < .50:
            t = R.choice(NUM); op, al = R.choice(STORE[t]); return self.addr(d) + self.between(d) + self.real(t, self.expr(t, d - 1)) + bytes([op]) + self.memarg(al)
        if k < .60:
            c = self.expr(I, d - 1); self.labels.append([])
            r = c + b"\x04\x40" + self.stmts(d - 1, 3) + (b"\x05" + self.stmts(d - 1, 3) if R.random() < .6 else b"") + b"\x0b"
            self.labels.pop(); return r
        if k < .74:
            free = [i for i, x in enumerate(self.locals) if x == I and i >= len(self.params) and i not in self.counters]
            if not free: return b"\x01"
            c = free[0]; self.counters.append(c)
            up = R.random() < .4; n = R.randrange(1, 12)
            self.labels.append([])       # out of the loop
            self.labels.append(None)     # (a branch to the loop's start is only its own count)
            # (every turn takes from one count for the whole module: no tangle runs for ever)
            body = b"\x23\x04\x41\x01\x6b\x24\x04\x23\x04\x41\x00\x48\x04\x40\x00\x0b" + self.stmts(d - 1, 4)
            if up: turn = b"\x20" + uleb(c) + b"\x41\x01\x6a\x22" + uleb(c) + b"\x41" + sleb(n) + bytes([R.choice([0x48, 0x49, 0x47])]) + b"\x0d\x00"
            else: turn = b"\x20" + uleb(c) + b"\x41\x7f\x6a\x22" + uleb(c) + (b"\x0d\x00" if R.random() < .7 else b"\x41\x00\x4a\x0d\x00")
            r = b"\x02\x40\x41" + sleb(0 if up else n) + b"\x21" + uleb(c) + b"\x03\x40" + body + turn + b"\x0b\x0b"
            self.labels.pop(); self.labels.pop(); self.counters.remove(c); return r
        if k < .82:
            n, want = self.branch(d)
            if want is None: return b"\x01"
            # out of here with values, if so
            r = self.give(want, d - 1) + self.expr(I, d - 1) + b"\x0d" + uleb(n)
            return r + b"\x1a" * len(want)
        if k < .87:
            self.labels.append([]); self.labels.append([]); self.labels.append([])
            r = b"\x02\x40\x02\x40\x02\x40" + self.expr(I, d - 1) + b"\x41\x03\x71\x0e\x03\x00\x01\x02\x01\x0b"
            self.labels.pop(); r += self.stmts(d - 1, 2) + (b"\x0c\x01" if R.random() < .5 else b"") + b"\x0b"
            self.labels.pop(); r += self.stmts(d - 1, 2) + b"\x0b"; self.labels.pop(); return r
        if k < .90:
            t = R.choice(NUM); return self.expr(t, d - 1) + b"\x24" + uleb({I: 0, L: 1, F: 2, D: 3}[t])
        if k < .93:
            w = b"\x41" + sleb(MASK) + b"\x71"
            if R.random() < .5: return self.expr(I, d - 1) + w + self.expr(I, d - 1) + b"\x41" + sleb(R.randrange(0, 200)) + b"\xfc\x0b\x00"
            return self.expr(I, d - 1) + w + self.expr(I, d - 1) + w + b"\x41" + sleb(R.randrange(0, 200)) + b"\xfc\x0a\x00\x00"
        if k < .96:
            c = [i for i, (p, r) in enumerate(self.sigs)]
            if not c: return b"\x01"
            i = R.choice(c); p, r = self.sigs[i]
            if i < self.tabn and R.random() < .5:
                return b"".join(self.expr(x, d - 2) for x in p) + b"\x41" + sleb(i) + b"\x11" + uleb(self.tidx(p, r)) + b"\x00" + b"\x1a" * len(r)
            return b"".join(self.expr(x, d - 2) for x in p) + b"\x10" + uleb(i) + b"\x1a" * len(r)
        if k < .98:
            # a block that takes values and gives others
            p = [R.choice(NUM) for _ in range(R.randrange(1, 3))]; r = [R.choice(NUM) for _ in range(R.randrange(0, 3))]
            self.labels.append(r); a = self.give(p, d - 1) + b"\x02" + self.btype(p, r)
            a += b"\x1a" * len(p) + self.stmts(d - 1, 1) + self.give(r, d - 1) + b"\x0b"; self.labels.pop()
            return a + b"\x1a" * len(r)
        n, want = self.branch(d)
        if want is None: return b"\x01"
        # an end in the middle, then code that is never run
        return self.expr(I, d - 1) + b"\x04\x40" + (lambda: (self.labels.append([]), self.give(self.labels[len(self.labels) - 2 - n], d - 1) + b"\x0c" + uleb(n + 1) + self.dead(), self.labels.pop())[1])() + b"\x0b"
    def dead(self):
        return b"" if R.random() < .5 else R.choice([b"\x6a\x1a", b"\x41\x05\x6a\x1a", b"\x00", b"\x1a", b"\x41\x01\x1b\x1a", b"\x42\x00\x41\x00\x28\x02\x00\x1a\x1a"])
    def body(self):
        code = b"".join(self.stmt(4) for _ in range(R.randrange(1, 6))) + self.give(self.res, 4)
        ls = self.locals[len(self.params):]
        b = vec([uleb(1) + bytes([t]) for t in ls]) + code + b"\x0b"
        return uleb(len(b)) + b

def make(seed):
    global R
    R = random.Random(seed)
    types, sigs, bodies = [], [], []
    n = R.randrange(4, 14); tabn = n
    for i in range(n):
        f = Fn(i, types, list(sigs), tabn); bodies.append(f.body()); sigs.append((f.params, f.res)); f.tidx(f.params, f.res)
    def sec(i, b): return bytes([i]) + uleb(len(b)) + b
    tsec = vec([b"\x60" + vec([bytes([p]) for p in ps]) + vec([bytes([r]) for r in rs]) for ps, rs in types])
    fsec = vec([uleb(types.index((tuple(p), tuple(r)))) for p, r in sigs])
    glob = vec([bytes([t]) + b"\x01" + {I: b"\x41\x07", L: b"\x42\x09", F: b"\x43" + struct.pack("<f", 1.5), D: b"\x44" + struct.pack("<d", -2.25)}[t] + b"\x0b" for t in NUM] + [b"\x7f\x01\x41" + sleb(300000) + b"\x0b"])
    exp = vec([uleb(len(b"f%d" % i)) + b"f%d" % i + b"\x00" + uleb(i) for i in range(n)] + [b"\x03mem\x02\x00"] + [b"\x02g%d\x03" % i + uleb(i) for i in range(4)])
    elem = vec([b"\x00\x41\x00\x0b" + vec([uleb(i) for i in range(n)])])
    data = vec([b"\x00\x41\x00\x0b" + vec([bytes([R.randrange(256)]) for _ in range(4096)])])
    return b"\0asm\1\0\0\0" + sec(1, tsec) + sec(3, fsec) + sec(4, vec([b"\x70\x00" + uleb(n)])) + sec(5, vec([b"\x01\x01\x02"])) + sec(6, glob) + sec(7, exp) + sec(9, elem) + sec(10, vec(bodies)) + sec(11, data), sigs
if __name__ == "__main__":
    first, count, out = int(sys.argv[1]), int(sys.argv[2]), sys.argv[3]
    with open(out, "wb") as f:
        for s in range(first, first + count):
            m, sigs = make(s)
            f.write(struct.pack("<II", s, len(m)) + m)
