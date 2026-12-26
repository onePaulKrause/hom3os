// Makes fixtures/audio/chrome.bin and index.txt: every case of fixtures/audio/cases.js rendered
// by Chromium's own OfflineAudioContext (what a browser's Web Audio produces, sample by sample),
// then every fixtures/audio/*.wav (tools/mkwavs.py) as Chromium's decodeAudioData gives it to a
// page at 48000 Hz.
// Run where Chromium is (never on the device, never in a build):
//   NODE_PATH=<where playwright is> node tools/mkaudiofixtures.js
// The engine's AUDIO check (hom3nfe audiocheck fixtures/audio) holds its own render of the same
// scripts to these samples.
const fs = require("fs");
const path = require("path");
const { chromium } = require("playwright");
const DIR = path.join(__dirname, "..", "fixtures", "audio");
(async () => {
  const src = fs.readFileSync(path.join(DIR, "cases.js"), "utf8");
  const b = await chromium.launch();
  const p = await b.newPage();
  await p.addScriptTag({ content: src });
  const names = await p.evaluate(() => Object.keys(CASES));
  const parts = [];
  const lines = ["# Chromium " + b.version() + ": name, channels, frames, sample rate, where its samples start in chrome.bin (in floats)"];
  let at = 0, extras = 0;
  for (const name of names) {
    const r = await p.evaluate(async (nm) => {
      const c = CASES[nm], rate = c.rate || 48000;
      const ctx = new OfflineAudioContext(c.ch, c.len, rate);
      await c.build(ctx);
      const buf = await ctx.startRendering();
      const out = [];
      const b64 = (f32) => {
        const u = new Uint8Array(f32.buffer.slice(f32.byteOffset, f32.byteOffset + f32.byteLength));
        let s = ""; for (let i = 0; i < u.length; i += 8192) s += String.fromCharCode.apply(null, u.subarray(i, i + 8192));
        return btoa(s);
      };
      for (let k = 0; k < c.ch; k++) out.push(b64(buf.getChannelData(k)));
      const extra = c.after ? new Float32Array(c.after(ctx, buf)) : null;
      return { ch: c.ch, len: c.len, rate: rate, data: out, after: extra ? b64(extra) : null, afterLen: extra ? extra.length : 0 };
    }, name);
    for (const d of r.data) parts.push(Buffer.from(d, "base64"));
    lines.push(["case", name, r.ch, r.len, r.rate, at].join(" "));
    at += r.ch * r.len;
    if (r.after !== null) {
      parts.push(Buffer.from(r.after, "base64"));
      lines.push(["case", name + "@after", 1, r.afterLen, 48000, at].join(" "));
      at += r.afterLen;
      extras++;
    }
  }
  const files = fs.readdirSync(DIR).filter((f) => f.endsWith(".wav")).sort();
  for (const file of files) {
    const r = await p.evaluate(async (b64) => {
      const bin = atob(b64), u = new Uint8Array(bin.length);
      for (let i = 0; i < bin.length; i++) u[i] = bin.charCodeAt(i);
      const ctx = new OfflineAudioContext(2, 128, 48000);
      let buf;
      try { buf = await ctx.decodeAudioData(u.buffer); } catch (e) { return { err: String(e && e.message ? e.message : e) }; }
      const out = [];
      for (let k = 0; k < buf.numberOfChannels; k++) {
        const v = new Uint8Array(buf.getChannelData(k).buffer.slice(0));
        let s = ""; for (let i = 0; i < v.length; i += 8192) s += String.fromCharCode.apply(null, v.subarray(i, i + 8192));
        out.push(btoa(s));
      }
      return { ch: buf.numberOfChannels, len: buf.length, rate: buf.sampleRate, data: out };
    }, fs.readFileSync(path.join(DIR, file)).toString("base64"));
    if (r.err) { console.error("ERR Chromium did not decode " + file + ": " + r.err); process.exit(1); }
    for (const d of r.data) parts.push(Buffer.from(d, "base64"));
    lines.push(["decode", file, r.ch, r.len, r.rate, at].join(" "));
    at += r.ch * r.len;
  }
  fs.writeFileSync(path.join(DIR, "chrome.bin"), Buffer.concat(parts));
  fs.writeFileSync(path.join(DIR, "index.txt"), lines.join("\n") + "\n");
  console.log("AUDIO FIXTURES: " + names.length + " cases (" + extras + " with numbers read back), " + files.length + " decoded files, " + at + " samples, Chromium " + b.version());
  await b.close();
})().catch((e) => { console.error("ERR", e.message); process.exit(1); });
