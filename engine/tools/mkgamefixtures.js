// Makes fixtures/games/wasm.txt: what V8 (node) answers for the interpreter's test modules, which
// the engine's own interpreter is held to (hom3nfe gamescheck fixtures/games):
//   ops.wasm    one function per numeric instruction (tools/mkwasmops.py makes it and its list),
//               each asked over every pair of the edge values below: the SHA-256 of its answers
//   ctl.wasm    branches, calls, tables, memory, traps (tools/mkwasmctl.py)
//   cprog_O0.wasm, cprog_O2.wasm   cprog.c, compiled without and with optimisation:
//               clang --target=wasm32 -O2 -nostdlib -Wl,--no-entry cprog.c -o cprog_O2.wasm
// Run: python3 tools/mkwasmops.py DIR; node tools/mkgamefixtures.js DIR/ops.list
const fs = require("fs"), path = require("path"), crypto = require("crypto");
const DIR = path.join(__dirname, "..", "fixtures", "games");
const load = (f) => new WebAssembly.Instance(new WebAssembly.Module(fs.readFileSync(path.join(DIR, f))), { env: { out: () => {} } });
const f32 = (x) => { const b = Buffer.alloc(4); b.writeFloatLE(x); return b.readUInt32LE(); };
const f64 = (x) => { const b = Buffer.alloc(8); b.writeDoubleLE(x); return b.readBigUInt64LE(); };
const V = {
  i32: [0, 1, 2, 3, 7, 31, 32, 33, 63, 64, 255, 256, 65535, 65536, 12345678, 0x7ffffffe, 0x7fffffff, 0x80000000, 0x80000001, 0xdeadbeef, 0xfffffffe, 0xffffffff, 0xff00ff00, 0x0f0f0f0f].map(BigInt),
  i64: [0n, 1n, 2n, 7n, 31n, 32n, 63n, 64n, 65n, 255n, 0x7fffffffn, 0x80000000n, 0xffffffffn, 0x100000000n, 0x7fffffffffffffffn, 0x8000000000000000n, 0x8000000000000001n, 0xffffffffffffffffn, 0xfffffffffffffffen, 0xdeadbeefcafebaben, 123456789012345n, 0x00ff00ff00ff00ffn],
  f32: [0, -0, 1, -1, 0.5, -0.5, 1.5, 2.5, -2.5, 3.5, -3.5, 0.49999997, 0.1, 1e10, -1e10, 2147483520, 2147483648, -2147483648, -2147483904, 4294967040, 4294967296, 9223371487098961920, 9223372036854775808, -9223372036854775808, -9223373136366403584, 18446742974197923840, 18446744073709551616, 8388607.5, -8388607.5, 3e-39, -3e-39, 3.4028234663852886e38, Infinity, -Infinity].map(f32).concat([0x7fc00000, 0xffc00000, 0x7fa00001, 0xff800001, 0x00000001, 0x80000001]).map(BigInt),
  f64: [0, -0, 1, -1, 0.5, -0.5, 1.5, 2.5, -2.5, 0.49999999999999994, 0.1, 1e300, -1e300, 2147483647.9, 2147483648, -2147483648.9, -2147483649, 4294967295.9, 4294967296, -0.9, -1, 9223372036854774784, 9223372036854775808, -9223372036854775808, -9223372036854777856, 18446744073709549568, 18446744073709551616, 4503599627370495.5, -4503599627370495.5, 4503599627370497, 2.2250738585072014e-308, 5e-324, -5e-324, 1.7976931348623157e308, Infinity, -Infinity, 3.4028235677973366e38, 1.401298464324817e-45, 7.006492321624085e-46].map(f64).concat([0x7ff8000000000000n, 0xfff8000000000000n, 0x7ff4000000000001n, 0xfff0000000000001n]),
};
const nan = (v, kind) => (kind === "f64" ? (v & 0x7ff0000000000000n) === 0x7ff0000000000000n && (v & 0x000fffffffffffffn) !== 0n : (v & 0x7f800000n) === 0x7f800000n && (v & 0x007fffffn) !== 0n);
const out = ["# made by tools/mkgamefixtures.js with node " + process.version + " (V8 " + process.versions.v8 + ")"];
for (const k of Object.keys(V)) out.push("values " + k + " " + V[k].join(","));
const ops = load("ops.wasm");
let answers = 0;
for (const line of fs.readFileSync(process.argv[2], "utf8").trim().split("\n")) {
  const [name, params, result, kind] = line.split(" ");
  const ps = params.split(","), f = ops.exports[name];
  const grid = ps.length === 1 ? V[ps[0]].map((a) => [a]) : V[ps[0]].flatMap((a) => V[ps[1]].map((b) => [a, b]));
  const got = grid.map((args) => {
    const js = args.map((a, i) => (ps[i] === "i64" || ps[i] === "f64" ? BigInt.asIntN(64, a) : Number(BigInt.asIntN(32, a))));
    let v;
    try { v = f(...js); } catch (e) { return "trap"; }
    v = typeof v === "bigint" ? BigInt.asUintN(64, v) : BigInt.asUintN(32, BigInt(v));
    // (which NaN comes out is left open by the standard)
    return kind === "float" && nan(v, result) ? "nan" : v.toString();
  });
  answers += got.length;
  out.push(["op", name, params, result, kind, got.length, crypto.createHash("sha256").update(got.join("\n")).digest("hex").slice(0, 16)].join(" "));
}
const calls = {
  "ctl.wasm": "br_drop:0 br_drop:1 br_nest:3 br_tab:0 br_tab:1 br_tab:2 br_tab:3 br_tab:99 loop_sum:10 ifelse:0 ifelse:4 multi:4 loop_param:5 multi_br:0 multi_br:1 dead:6 ret_deep:4 glob:5 glob:7 callind:0 callind:1 callind:2 callind:3 callind:-1 grow:1 grow:2 load:64 load:262142 load:262140 store:100 store:65533 unreach:0 unreach:1 rec:1 fill:32 datainit:40",
  "cprog_O0.wasm": "fib:20 loops:100000 switches:100000 indirect:100000 i64ops:123456789,987654321 floats:20000 memops:20 structs:1000 deep:2,9 conv:1000",
  "cprog_O2.wasm": "fib:20 loops:100000 switches:100000 indirect:100000 i64ops:123456789,987654321 floats:20000 memops:20 structs:1000 deep:2,9 conv:1000",
};
let made = 0;
for (const file of Object.keys(calls)) {
  const inst = load(file);
  for (const c of calls[file].split(" ")) {
    const [name, args] = c.split(":");
    let r;
    try {
      try { r = inst.exports[name](...args.split(",").map(Number)); } catch (e) { if (e instanceof TypeError) r = inst.exports[name](...args.split(",").map(BigInt)); else throw e; }
      if (typeof r === "number" && name === "floats") r = f64(r);
      r = typeof r === "bigint" ? BigInt.asUintN(64, r).toString() : BigInt.asUintN(32, BigInt(r)).toString();
    } catch (e) { r = "trap"; }
    out.push(["call", file, name, args, r].join(" "));
    made++;
  }
}
// random.bin: programs made at random (tools/mkwasmrandom.py 7001 44 fixtures/games/random.bin), each
// function called four times: the SHA-256 of all its answers, then of its memory afterwards
{
  const b = fs.readFileSync(path.join(DIR, "random.bin")), buf = new ArrayBuffer(8), dv = new DataView(buf);
  const b32 = (v) => { dv.setFloat32(0, v, true); return dv.getUint32(0, true); }, b64 = (v) => { dv.setFloat64(0, v, true); return dv.getBigUint64(0, true); };
  const sigs = (m) => {
    let p = 8; const u = () => { let v = 0, s = 0, c; do { c = m[p++]; v |= (c & 127) << s; s += 7; } while (c & 128); return v >>> 0; };
    const types = [], fn = [];
    while (p < m.length) { const id = m[p++], n = u(), end = p + n; if (id === 1) { const c = u(); for (let i = 0; i < c; i++) { p++; const a = []; for (let k = 0; k < 2; k++) { const l = u(); a.push([...m.slice(p, p + l)]); p += l; } types.push(a); } } if (id === 3) { const c = u(); for (let i = 0; i < c; i++) fn.push(u()); } p = end; }
    return fn.map((t) => types[t]);
  };
  const A = [[0n, 0n, 0n, 0n], [1n, 2n, 3n, 4n], [0xffffffffn, 0x7fffffffn, 0x80000000n, 5n], [12345678n, 0x3f800000n, 0xc0490fdbn, 99n]];
  let at = 0;
  while (at < b.length) {
    const seed = b.readUInt32LE(at), n = b.readUInt32LE(at + 4), m = b.subarray(at + 8, at + 8 + n); at += 8 + n;
    let inst;
    try { inst = new WebAssembly.Instance(new WebAssembly.Module(m), {}); } catch (e) { out.push("random " + seed + " refused -"); continue; }
    const h = [];
    sigs(m).forEach(([ps, rs], i) => { for (const a of A) {
      const args = ps.map((t, k) => t === 0x7f ? Number(BigInt.asIntN(32, a[k])) : t === 0x7e ? BigInt.asIntN(64, a[k] * 0x100000001n) : t === 0x7d ? (dv.setUint32(0, Number(a[k]), true), dv.getFloat32(0, true)) : Number(a[k]) / 7);
      let r;
      try { r = inst.exports["f" + i](...args); r = rs.length === 0 ? [] : rs.length === 1 ? [r] : r; r = r.map((v, k) => rs[k] === 0x7f ? (v >>> 0).toString() : rs[k] === 0x7e ? BigInt.asUintN(64, v).toString() : v !== v ? "nan" : (rs[k] === 0x7d ? b32(v) : b64(v)).toString()).join(","); } catch (e) { r = "trap"; }
      h.push(r);
    } });
    const sha = (x) => crypto.createHash("sha256").update(x).digest("hex").slice(0, 16);
    out.push(["random", seed, sha(h.join(";")), sha(Buffer.from(inst.exports.mem.buffer))].join(" "));
  }
}
fs.writeFileSync(path.join(DIR, "wasm.txt"), out.join("\n") + "\n");
console.log(answers + " answers of " + out.filter((l) => l.startsWith("op ")).length + " instructions, " + made + " calls");
