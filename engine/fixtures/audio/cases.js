// Sound cases: each builds a Web Audio graph on the context it is given. Chromium renders them
// (tools/mkaudiofixtures.js, where Chromium is) into chrome.bin; the engine renders the same
// scripts through its page runtime and the AUDIO check holds its samples to Chromium's.
// A case: ch (the context's channels), len (frames), rate (default 48000), build(ctx): may
// return a promise the render waits for; after(ctx): numbers a script reads back once the
// render is done (an analyser's data, a filter's response), held to Chromium's as "name@after".
var CASES = (function () {
  "use strict";
  // a fixed noise (the same in every browser and in the engine): a linear congruential stream
  function noise(n, seed) {
    var a = new Float32Array(n), s = seed >>> 0;
    for (var i = 0; i < n; i++) { s = (s * 1664525 + 1013904223) >>> 0; a[i] = s / 2147483648 - 1; }
    return a;
  }
  function noiseBuf(ctx, n, seed, ch, rate) {
    var b = ctx.createBuffer(ch || 1, n, rate || ctx.sampleRate);
    for (var c = 0; c < (ch || 1); c++) b.getChannelData(c).set(noise(n, seed + c * 977));
    return b;
  }
  function osc(ctx, type, f) { var o = ctx.createOscillator(); o.type = type; o.frequency.value = f; return o; }
  function unit(ctx) { var c = ctx.createConstantSource(); c.start(0); return c; }
  // the gain's own value, sample by sample: a constant 1 through it
  function gainOf(ctx, f) { var g = ctx.createGain(); unit(ctx).connect(g); g.connect(ctx.destination); f(g.gain, g); }
  function play(ctx, node) { node.connect(ctx.destination); if (node.start) node.start(0); return node; }
  function filt(type, f, q, gain, detune) {
    return function (ctx) {
      var s = ctx.createBufferSource(); s.buffer = noiseBuf(ctx, 2400, 7);
      var b = ctx.createBiquadFilter(); b.type = type; b.frequency.value = f; b.Q.value = q; b.gain.value = gain || 0; if (detune) b.detune.value = detune;
      s.connect(b); b.connect(ctx.destination); s.start(0);
    };
  }
  var C = {};
  // ---- oscillators
  C.osc_sine = { ch: 1, len: 2400, build: function (ctx) { play(ctx, osc(ctx, "sine", 440)); } };
  C.osc_square = { ch: 1, len: 2400, build: function (ctx) { play(ctx, osc(ctx, "square", 220)); } };
  C.osc_saw = { ch: 1, len: 2400, build: function (ctx) { play(ctx, osc(ctx, "sawtooth", 110)); } };
  C.osc_triangle = { ch: 1, len: 2400, build: function (ctx) { play(ctx, osc(ctx, "triangle", 330)); } };
  C.osc_square_high = { ch: 1, len: 1200, build: function (ctx) { play(ctx, osc(ctx, "square", 3000)); } };
  C.osc_saw_mid = { ch: 1, len: 1200, build: function (ctx) { play(ctx, osc(ctx, "sawtooth", 1234.5)); } };
  C.osc_saw_low = { ch: 1, len: 9600, build: function (ctx) { play(ctx, osc(ctx, "sawtooth", 7)); } };
  C.osc_lfo3 = { ch: 1, len: 9600, build: function (ctx) { play(ctx, osc(ctx, "triangle", 2.5)); } };
  C.osc_lfo5 = { ch: 1, len: 9600, build: function (ctx) { play(ctx, osc(ctx, "sine", 1.25)); } };
  C.osc_detune = { ch: 1, len: 2400, build: function (ctx) { var o = osc(ctx, "square", 440); o.detune.value = 700; play(ctx, o); } };
  C.osc_negative = { ch: 1, len: 1200, build: function (ctx) { play(ctx, osc(ctx, "sawtooth", -440)); } };
  C.osc_start_frac = { ch: 1, len: 2400, build: function (ctx) { var o = osc(ctx, "sine", 1000); o.connect(ctx.destination); o.start(0.0101); o.stop(0.0333); } };
  C.osc_start_frac_saw = { ch: 1, len: 2400, build: function (ctx) { var o = osc(ctx, "sawtooth", 523.25); o.connect(ctx.destination); o.start(0.00707); o.stop(0.04141); } };
  C.osc_freq_ramp = { ch: 1, len: 4800, build: function (ctx) { var o = ctx.createOscillator(); o.type = "sawtooth"; o.frequency.setValueAtTime(880, 0); o.frequency.exponentialRampToValueAtTime(110, 0.09); play(ctx, o); } };
  C.osc_freq_ramp_late = { ch: 1, len: 4800, build: function (ctx) { var o = ctx.createOscillator(); o.type = "square"; o.frequency.setValueAtTime(300, 0.011); o.frequency.linearRampToValueAtTime(1500, 0.08); o.connect(ctx.destination); o.start(0.0107); o.stop(0.095); } };
  C.osc_freq_step = { ch: 1, len: 2400, build: function (ctx) { var o = osc(ctx, "square", 200); o.frequency.setValueAtTime(400, 0.02); play(ctx, o); } };
  C.osc_detune_ramp = { ch: 1, len: 2400, build: function (ctx) { var o = osc(ctx, "triangle", 440); o.detune.setValueAtTime(0, 0); o.detune.linearRampToValueAtTime(1200, 0.05); play(ctx, o); } };
  C.osc_fm = { ch: 1, len: 2400, build: function (ctx) { var c = osc(ctx, "sine", 440), m = osc(ctx, "sine", 110), g = ctx.createGain(); g.gain.value = 200; m.connect(g); g.connect(c.frequency); m.start(0); play(ctx, c); } };
  C.osc_custom = { ch: 1, len: 2400, build: function (ctx) { var o = ctx.createOscillator(); o.frequency.value = 300; o.setPeriodicWave(ctx.createPeriodicWave(new Float32Array([0, 0.2, 0, 0.5, 0.1]), new Float32Array([0, 1, 0.6, 0, 0.3]))); play(ctx, o); } };
  C.osc_custom_raw = { ch: 1, len: 2400, build: function (ctx) { var o = ctx.createOscillator(); o.frequency.value = 300; o.setPeriodicWave(ctx.createPeriodicWave(new Float32Array([0, 0.2, 0, 0.25]), new Float32Array([0, 0.4, 0.3, 0]), { disableNormalization: true })); play(ctx, o); } };
  C.osc_past_event = { ch: 1, len: 2400, build: function (ctx) { var o = ctx.createOscillator(); o.frequency.setValueAtTime(880, 0.001); o.connect(ctx.destination); o.start(0.0201); } };
  C.osc_event_at_start = { ch: 1, len: 2400, build: function (ctx) { var o = ctx.createOscillator(); o.frequency.setValueAtTime(880, 0.0201); o.connect(ctx.destination); o.start(0.0201); } };
  C.osc_default_late = { ch: 1, len: 2400, build: function (ctx) { var o = ctx.createOscillator(); o.connect(ctx.destination); o.start(0.0101); } };
  C.osc_ramp_before_start = { ch: 1, len: 2400, build: function (ctx) { var o = ctx.createOscillator(); o.frequency.setValueAtTime(300, 0); o.frequency.linearRampToValueAtTime(600, 0.05); o.connect(ctx.destination); o.start(0.0101); } };
  C.osc_lfo_before_start = { ch: 1, len: 2400, build: function (ctx) { var c = osc(ctx, "sine", 440), m = osc(ctx, "sine", 100), g = ctx.createGain(); g.gain.value = 200; m.connect(g); g.connect(c.frequency); m.start(0); c.connect(ctx.destination); c.start(0.0101); } };
  C.osc_44k = { ch: 1, len: 2205, rate: 44100, build: function (ctx) { play(ctx, osc(ctx, "square", 261.63)); } };
  C.osc_22k = { ch: 1, len: 1102, rate: 22050, build: function (ctx) { play(ctx, osc(ctx, "sawtooth", 196)); } };
  C.osc_96k = { ch: 1, len: 2400, rate: 96000, build: function (ctx) { play(ctx, osc(ctx, "sawtooth", 440)); } };
  // ---- a parameter's own values
  C.par_set = { ch: 1, len: 2400, build: function (ctx) { gainOf(ctx, function (p) { p.value = 0.25; p.setValueAtTime(0.5, 0.01); p.setValueAtTime(0.75, 0.02003); p.setValueAtTime(0.1, 0.0300099); }); } };
  C.par_linear = { ch: 1, len: 2400, build: function (ctx) { gainOf(ctx, function (p) { p.setValueAtTime(0, 0); p.linearRampToValueAtTime(1, 0.0123); p.linearRampToValueAtTime(0.2, 0.031); p.linearRampToValueAtTime(0.9, 0.049); }); } };
  C.par_linear_first = { ch: 1, len: 2400, build: function (ctx) { gainOf(ctx, function (p) { p.value = 0.3; p.linearRampToValueAtTime(1, 0.03); }); } };
  C.par_exp = { ch: 1, len: 2400, build: function (ctx) { gainOf(ctx, function (p) { p.setValueAtTime(1, 0.002); p.exponentialRampToValueAtTime(0.001, 0.04); }); } };
  C.par_exp_zero = { ch: 1, len: 2400, build: function (ctx) { gainOf(ctx, function (p) { p.setValueAtTime(0, 0); p.exponentialRampToValueAtTime(0.8, 0.015); p.exponentialRampToValueAtTime(-0.5, 0.03); p.exponentialRampToValueAtTime(-0.05, 0.045); }); } };
  C.par_target = { ch: 1, len: 4800, build: function (ctx) { gainOf(ctx, function (p) { p.setValueAtTime(1, 0); p.setTargetAtTime(0.2, 0.0101, 0.012); p.setTargetAtTime(0.9, 0.06, 0.004); }); } };
  C.par_target_ramp = { ch: 1, len: 4800, build: function (ctx) { gainOf(ctx, function (p) { p.setValueAtTime(1, 0); p.setTargetAtTime(0, 0.01, 0.02); p.linearRampToValueAtTime(0.7, 0.06); }); } };
  C.par_curve = { ch: 1, len: 2400, build: function (ctx) { gainOf(ctx, function (p) { p.setValueCurveAtTime(new Float32Array([0, 1, 0.5, 1, 0.25]), 0.005, 0.03); p.linearRampToValueAtTime(1, 0.045); }); } };
  C.par_cancel = { ch: 1, len: 2400, build: function (ctx) { gainOf(ctx, function (p) { p.setValueAtTime(0.2, 0); p.linearRampToValueAtTime(1, 0.02); p.linearRampToValueAtTime(0, 0.04); p.cancelScheduledValues(0.03); }); } };
  C.par_cancel_hold = { ch: 1, len: 2400, build: function (ctx) { gainOf(ctx, function (p) { p.setValueAtTime(0.2, 0); p.linearRampToValueAtTime(1, 0.04); p.cancelAndHoldAtTime(0.02); }); } };
  C.par_cancel_hold_exp = { ch: 1, len: 2400, build: function (ctx) { gainOf(ctx, function (p) { p.setValueAtTime(1, 0); p.exponentialRampToValueAtTime(0.01, 0.04); p.cancelAndHoldAtTime(0.0151); p.linearRampToValueAtTime(1, 0.045); }); } };
  C.par_cancel_hold_target = { ch: 1, len: 2400, build: function (ctx) { gainOf(ctx, function (p) { p.setValueAtTime(1, 0); p.setTargetAtTime(0, 0.005, 0.01); p.cancelAndHoldAtTime(0.02); }); } };
  C.par_cancel_hold_curve = { ch: 1, len: 2400, build: function (ctx) { gainOf(ctx, function (p) { p.setValueCurveAtTime(new Float32Array([0, 1, 0.2, 0.8, 0.4]), 0.004, 0.04); p.cancelAndHoldAtTime(0.0213); }); } };
  C.par_cancel_curve = { ch: 1, len: 2400, build: function (ctx) { gainOf(ctx, function (p) { p.value = 0.6; p.setValueCurveAtTime(new Float32Array([0, 1, 0.2, 0.8, 0.4]), 0.004, 0.04); p.cancelScheduledValues(0.0213); }); } };
  C.par_value_after = { ch: 1, len: 2400, build: function (ctx) { gainOf(ctx, function (p) { p.setValueAtTime(0.5, 0.01); p.linearRampToValueAtTime(1, 0.02); p.value = 0.1; }); } };
  C.par_am = { ch: 1, len: 2400, build: function (ctx) { var c = osc(ctx, "sine", 880), g = ctx.createGain(), m = osc(ctx, "sine", 60), d = ctx.createGain(); g.gain.value = 0.5; d.gain.value = 0.4; m.connect(d); d.connect(g.gain); c.connect(g); g.connect(ctx.destination); c.start(0); m.start(0.004); } };
  C.par_clamp = { ch: 1, len: 1200, build: function (ctx) { var s = ctx.createBufferSource(); s.buffer = noiseBuf(ctx, 1200, 3); var d = ctx.createDelay(0.01); d.delayTime.setValueAtTime(0, 0); d.delayTime.linearRampToValueAtTime(0.05, 0.02); s.connect(d); d.connect(ctx.destination); s.start(0); } };
  C.const_source = { ch: 1, len: 2400, build: function (ctx) { var c = ctx.createConstantSource(); c.offset.setValueAtTime(-0.5, 0.01); c.offset.linearRampToValueAtTime(0.75, 0.03); c.connect(ctx.destination); c.start(0.0052); c.stop(0.0417); } };
  // (times that fall a hair to one side of a frame)
  C.const_above = { ch: 1, len: 2400, build: function (ctx) { var c = ctx.createConstantSource(); c.connect(ctx.destination); c.start(0.017); c.stop(0.034); } };
  C.const_below = { ch: 1, len: 2400, build: function (ctx) { var c = ctx.createConstantSource(); c.connect(ctx.destination); c.start(0.009); c.stop(0.018); } };
  C.buf_above = { ch: 1, len: 2400, build: function (ctx) { var s = ctx.createBufferSource(); s.buffer = noiseBuf(ctx, 1000, 53); s.connect(ctx.destination); s.start(0.017); s.stop(0.034); } };
  C.buf_below = { ch: 1, len: 2400, build: function (ctx) { var s = ctx.createBufferSource(); s.buffer = noiseBuf(ctx, 1000, 54); s.connect(ctx.destination); s.start(0.009); s.stop(0.018); } };
  C.osc_above = { ch: 1, len: 2400, build: function (ctx) { var o = ctx.createOscillator(); o.connect(ctx.destination); o.start(0.017); o.stop(0.034); } };
  C.osc_below = { ch: 1, len: 2400, build: function (ctx) { var o = ctx.createOscillator(); o.connect(ctx.destination); o.start(0.009); o.stop(0.018); } };
  C.par_above = { ch: 1, len: 2400, build: function (ctx) { gainOf(ctx, function (p) { p.setValueAtTime(0.5, 0.017); p.setValueAtTime(0.25, 0.018); p.linearRampToValueAtTime(0.75, 0.034); p.setValueAtTime(0.1, 0.036); }); } };
  // ---- buffers
  C.buf_plain = { ch: 1, len: 2400, build: function (ctx) { var s = ctx.createBufferSource(); s.buffer = noiseBuf(ctx, 1800, 11); play(ctx, s); } };
  C.buf_late = { ch: 1, len: 2400, build: function (ctx) { var s = ctx.createBufferSource(); s.buffer = noiseBuf(ctx, 1000, 12); s.connect(ctx.destination); s.start(0.0125); } };
  C.buf_frac = { ch: 1, len: 2400, build: function (ctx) { var s = ctx.createBufferSource(); s.buffer = noiseBuf(ctx, 1000, 13); s.connect(ctx.destination); s.start(0.01003); } };
  C.buf_rate = { ch: 1, len: 2400, build: function (ctx) { var s = ctx.createBufferSource(); s.buffer = noiseBuf(ctx, 3000, 14); s.playbackRate.value = 1.37; play(ctx, s); } };
  C.buf_detune = { ch: 1, len: 2400, build: function (ctx) { var s = ctx.createBufferSource(); s.buffer = noiseBuf(ctx, 3000, 15); s.playbackRate.value = 0.8; s.detune.value = -500; play(ctx, s); } };
  C.buf_resample = { ch: 1, len: 2400, build: function (ctx) { var s = ctx.createBufferSource(); s.buffer = noiseBuf(ctx, 900, 16, 1, 22050); play(ctx, s); } };
  C.buf_resample_up = { ch: 1, len: 2400, build: function (ctx) { var s = ctx.createBufferSource(); s.buffer = noiseBuf(ctx, 4000, 17, 1, 96000); s.connect(ctx.destination); s.start(0.0031); } };
  C.buf_loop = { ch: 1, len: 2400, build: function (ctx) { var s = ctx.createBufferSource(); s.buffer = noiseBuf(ctx, 500, 18); s.loop = true; play(ctx, s); } };
  C.buf_loop_points = { ch: 1, len: 2400, build: function (ctx) { var s = ctx.createBufferSource(); s.buffer = noiseBuf(ctx, 900, 19); s.loop = true; s.loopStart = 0.004; s.loopEnd = 0.0111; s.playbackRate.value = 1.1; play(ctx, s); } };
  C.buf_grain = { ch: 1, len: 2400, build: function (ctx) { var s = ctx.createBufferSource(); s.buffer = noiseBuf(ctx, 2000, 20); s.connect(ctx.destination); s.start(0.005, 0.0102, 0.0155); } };
  C.buf_grain_loop = { ch: 1, len: 2400, build: function (ctx) { var s = ctx.createBufferSource(); s.buffer = noiseBuf(ctx, 400, 21); s.loop = true; s.connect(ctx.destination); s.start(0.002, 0.001, 0.03); } };
  C.buf_stop = { ch: 1, len: 2400, build: function (ctx) { var s = ctx.createBufferSource(); s.buffer = noiseBuf(ctx, 2400, 22); s.connect(ctx.destination); s.start(0.001); s.stop(0.0207); } };
  C.buf_stereo = { ch: 2, len: 1200, build: function (ctx) { var s = ctx.createBufferSource(); s.buffer = noiseBuf(ctx, 1000, 23, 2); play(ctx, s); } };
  C.buf_rate_ramp = { ch: 1, len: 2400, build: function (ctx) { var s = ctx.createBufferSource(); s.buffer = noiseBuf(ctx, 4800, 24); s.playbackRate.setValueAtTime(0.5, 0); s.playbackRate.linearRampToValueAtTime(2, 0.04); play(ctx, s); } };
  C.buf_zero_rate = { ch: 1, len: 1200, build: function (ctx) { var s = ctx.createBufferSource(); s.buffer = noiseBuf(ctx, 1200, 25); s.playbackRate.setValueAtTime(1, 0); s.playbackRate.setValueAtTime(-1, 0.01); play(ctx, s); } };
  // (played backwards: a playback rate below zero)
  C.buf_rev_start = { ch: 1, len: 1200, build: function (ctx) { var s = ctx.createBufferSource(); s.buffer = noiseBuf(ctx, 600, 26); s.playbackRate.value = -1; play(ctx, s); } };
  C.buf_rev_offset = { ch: 1, len: 1200, build: function (ctx) { var s = ctx.createBufferSource(); s.buffer = noiseBuf(ctx, 600, 27); s.playbackRate.value = -1; s.connect(ctx.destination); s.start(0.001, 0.0101); } };
  C.buf_rev_frac = { ch: 1, len: 1200, build: function (ctx) { var s = ctx.createBufferSource(); s.buffer = noiseBuf(ctx, 600, 28); s.playbackRate.value = -0.7; s.connect(ctx.destination); s.start(0.001, 0.0101); } };
  C.buf_rev_loop = { ch: 1, len: 1200, build: function (ctx) { var s = ctx.createBufferSource(); s.buffer = noiseBuf(ctx, 300, 29); s.playbackRate.value = -1; s.loop = true; s.connect(ctx.destination); s.start(0, 0.002); } };
  C.buf_rev_loop_points = { ch: 1, len: 2400, build: function (ctx) { var s = ctx.createBufferSource(); s.buffer = noiseBuf(ctx, 900, 30); s.playbackRate.value = -1.3; s.loop = true; s.loopStart = 0.004; s.loopEnd = 0.0111; s.connect(ctx.destination); s.start(0, 0.015); } };
  C.buf_rev_ramp = { ch: 1, len: 2400, build: function (ctx) { var s = ctx.createBufferSource(); s.buffer = noiseBuf(ctx, 2000, 31); s.playbackRate.setValueAtTime(1.5, 0); s.playbackRate.linearRampToValueAtTime(-1.5, 0.04); play(ctx, s); } };
  C.buf_rev_end = { ch: 1, len: 1200, build: function (ctx) { var s = ctx.createBufferSource(); s.buffer = noiseBuf(ctx, 600, 32); s.playbackRate.value = -0.5; s.connect(ctx.destination); s.start(0, 0.0125); } };
  C.buf_rev_resample = { ch: 1, len: 1200, build: function (ctx) { var s = ctx.createBufferSource(); s.buffer = noiseBuf(ctx, 400, 33, 1, 22050); s.playbackRate.value = -1; s.connect(ctx.destination); s.start(0, 0.012); } };
  C.buf_hold = { ch: 1, len: 1200, build: function (ctx) { var s = ctx.createBufferSource(); s.buffer = noiseBuf(ctx, 1200, 34); s.playbackRate.setValueAtTime(1.25, 0); s.playbackRate.setValueAtTime(0, 0.01); s.playbackRate.setValueAtTime(1, 0.02); play(ctx, s); } };
  C.buf_loop_points_rate1 = { ch: 1, len: 2400, build: function (ctx) { var s = ctx.createBufferSource(); s.buffer = noiseBuf(ctx, 900, 35); s.loop = true; s.loopStart = 0.004; s.loopEnd = 0.0111; play(ctx, s); } };
  C.buf_loop_frac_end = { ch: 1, len: 2400, build: function (ctx) { var s = ctx.createBufferSource(); s.buffer = noiseBuf(ctx, 333, 36); s.loop = true; s.playbackRate.value = 0.9; play(ctx, s); } };
  C.buf_end_frac = { ch: 1, len: 1200, build: function (ctx) { var s = ctx.createBufferSource(); s.buffer = noiseBuf(ctx, 333, 37); s.playbackRate.value = 0.9; play(ctx, s); } };
  C.buf_fwd_frac_offset = { ch: 1, len: 1200, build: function (ctx) { var s = ctx.createBufferSource(); s.buffer = noiseBuf(ctx, 900, 38); s.playbackRate.value = 0.7; s.connect(ctx.destination); s.start(0.001, 0.0101); } };
  C.buf_rev_substart = { ch: 1, len: 1200, build: function (ctx) { var s = ctx.createBufferSource(); s.buffer = noiseBuf(ctx, 600, 39); s.playbackRate.value = -1; s.connect(ctx.destination); s.start(0.00101, 0.0101); } };
  C.buf_rev_before_loop = { ch: 1, len: 1200, build: function (ctx) { var s = ctx.createBufferSource(); s.buffer = noiseBuf(ctx, 900, 40); s.playbackRate.value = -1; s.loop = true; s.loopStart = 0.004; s.loopEnd = 0.0111; s.connect(ctx.destination); s.start(0, 0.002); } };
  C.buf_rev_dur = { ch: 1, len: 1200, build: function (ctx) { var s = ctx.createBufferSource(); s.buffer = noiseBuf(ctx, 900, 41); s.playbackRate.value = -1; s.connect(ctx.destination); s.start(0, 0.0101, 0.004); } };
  C.buf_fwd_after_loop = { ch: 1, len: 1200, build: function (ctx) { var s = ctx.createBufferSource(); s.buffer = noiseBuf(ctx, 900, 42); s.playbackRate.value = 1.25; s.loop = true; s.loopStart = 0.004; s.loopEnd = 0.0111; s.connect(ctx.destination); s.start(0, 0.015); } };
  C.buf_fwd_dur_rate = { ch: 1, len: 1200, build: function (ctx) { var s = ctx.createBufferSource(); s.buffer = noiseBuf(ctx, 900, 43); s.playbackRate.value = 2; s.connect(ctx.destination); s.start(0.001, 0.0021, 0.0102); } };
  C.buf_rev_stop = { ch: 1, len: 1200, build: function (ctx) { var s = ctx.createBufferSource(); s.buffer = noiseBuf(ctx, 900, 44); s.playbackRate.value = -0.5; s.connect(ctx.destination); s.start(0, 0.0101); s.stop(0.0052); } };
  C.buf_rev_detune = { ch: 1, len: 1200, build: function (ctx) { var s = ctx.createBufferSource(); s.buffer = noiseBuf(ctx, 900, 45); s.playbackRate.value = -1; s.detune.value = 700; s.connect(ctx.destination); s.start(0, 0.0151); } };
  C.buf_rate_after_start = { ch: 1, len: 1200, build: function (ctx) { var s = ctx.createBufferSource(); s.buffer = noiseBuf(ctx, 900, 46); s.connect(ctx.destination); s.start(0.001, 0.0101); s.playbackRate.value = 0.7; } };
  C.buf_rate_event = { ch: 1, len: 1200, build: function (ctx) { var s = ctx.createBufferSource(); s.buffer = noiseBuf(ctx, 900, 47); s.playbackRate.setValueAtTime(0.7, 0); s.connect(ctx.destination); s.start(0.001, 0.0101); } };
  C.buf_detune_frac = { ch: 1, len: 1200, build: function (ctx) { var s = ctx.createBufferSource(); s.buffer = noiseBuf(ctx, 900, 48); s.detune.value = 100; s.connect(ctx.destination); s.start(0.001, 0.0101); } };
  C.buf_resample_frac = { ch: 1, len: 1200, build: function (ctx) { var s = ctx.createBufferSource(); s.buffer = noiseBuf(ctx, 600, 49, 1, 22050); s.connect(ctx.destination); s.start(0.001, 0.0101); } };
  C.buf_rate1_dur = { ch: 1, len: 1200, build: function (ctx) { var s = ctx.createBufferSource(); s.buffer = noiseBuf(ctx, 900, 50); s.connect(ctx.destination); s.start(0.001, 0.0101, 0.0052); } };
  C.buf_rate_change = { ch: 1, len: 1200, build: function (ctx) { var s = ctx.createBufferSource(); s.buffer = noiseBuf(ctx, 1200, 51); s.playbackRate.setValueAtTime(0.7, 0.01); s.connect(ctx.destination); s.start(0.001, 0.0101); } };
  C.buf_rate1_frac_loop = { ch: 1, len: 1200, build: function (ctx) { var s = ctx.createBufferSource(); s.buffer = noiseBuf(ctx, 300, 52); s.loop = true; s.connect(ctx.destination); s.start(0.001, 0.0033); } };
  // ---- filters
  C.bq_lowpass = { ch: 1, len: 2400, build: filt("lowpass", 1200, 4) };
  C.bq_highpass = { ch: 1, len: 2400, build: filt("highpass", 3000, 7) };
  C.bq_bandpass = { ch: 1, len: 2400, build: filt("bandpass", 2000, 5) };
  C.bq_lowshelf = { ch: 1, len: 2400, build: filt("lowshelf", 500, 1, 9) };
  C.bq_highshelf = { ch: 1, len: 2400, build: filt("highshelf", 4000, 1, -12) };
  C.bq_peaking = { ch: 1, len: 2400, build: filt("peaking", 1500, 3, 8) };
  C.bq_notch = { ch: 1, len: 2400, build: filt("notch", 2500, 6) };
  C.bq_allpass = { ch: 1, len: 2400, build: filt("allpass", 1800, 2) };
  C.bq_detune = { ch: 1, len: 2400, build: filt("lowpass", 800, 1, 0, 1200) };
  C.bq_edges = { ch: 1, len: 2400, build: function (ctx) { var s = ctx.createBufferSource(); s.buffer = noiseBuf(ctx, 2400, 8); var a = ctx.createBiquadFilter(); a.type = "lowpass"; a.frequency.value = 24000; var b = ctx.createBiquadFilter(); b.type = "peaking"; b.frequency.value = 1000; b.Q.value = 0; b.gain.value = 6; s.connect(a); a.connect(b); b.connect(ctx.destination); s.start(0); } };
  C.bq_sweep = { ch: 1, len: 4800, build: function (ctx) { var s = ctx.createBufferSource(); s.buffer = noiseBuf(ctx, 4800, 9); var b = ctx.createBiquadFilter(); b.type = "lowpass"; b.Q.value = 8; b.frequency.setValueAtTime(200, 0); b.frequency.exponentialRampToValueAtTime(8000, 0.08); s.connect(b); b.connect(ctx.destination); s.start(0); } };
  C.bq_q_ramp = { ch: 1, len: 2400, build: function (ctx) { var s = ctx.createBufferSource(); s.buffer = noiseBuf(ctx, 2400, 10); var b = ctx.createBiquadFilter(); b.type = "bandpass"; b.frequency.value = 1000; b.Q.setValueAtTime(0.5, 0); b.Q.linearRampToValueAtTime(20, 0.04); s.connect(b); b.connect(ctx.destination); s.start(0); } };
  // ---- delay, pan, shape
  C.delay_fixed = { ch: 1, len: 2400, build: function (ctx) { var s = ctx.createBufferSource(); s.buffer = noiseBuf(ctx, 800, 30); var d = ctx.createDelay(); d.delayTime.value = 0.01237; s.connect(d); d.connect(ctx.destination); s.start(0); } };
  C.delay_short = { ch: 1, len: 1200, build: function (ctx) { var s = ctx.createBufferSource(); s.buffer = noiseBuf(ctx, 800, 31); var d = ctx.createDelay(0.5); d.delayTime.value = 0.00051; s.connect(d); d.connect(ctx.destination); s.connect(ctx.destination); s.start(0); } };
  C.delay_mod = { ch: 1, len: 2400, build: function (ctx) { var s = osc(ctx, "sawtooth", 330), d = ctx.createDelay(), m = osc(ctx, "sine", 37), g = ctx.createGain(); d.delayTime.value = 0.004; g.gain.value = 0.002; m.connect(g); g.connect(d.delayTime); s.connect(d); d.connect(ctx.destination); s.start(0); m.start(0); } };
  C.delay_feedback = { ch: 1, len: 4800, build: function (ctx) { var s = ctx.createBufferSource(); s.buffer = noiseBuf(ctx, 300, 32); var d = ctx.createDelay(), f = ctx.createGain(); d.delayTime.value = 0.0071; f.gain.value = 0.6; s.connect(d); d.connect(f); f.connect(d); d.connect(ctx.destination); s.connect(ctx.destination); s.start(0); } };
  C.delay_feedback_short = { ch: 1, len: 2400, build: function (ctx) { var s = ctx.createBufferSource(); s.buffer = noiseBuf(ctx, 200, 33); var d = ctx.createDelay(), f = ctx.createGain(); d.delayTime.value = 0.001; f.gain.value = 0.5; s.connect(d); d.connect(f); f.connect(d); d.connect(ctx.destination); s.start(0); } };
  C.pan_mono = { ch: 2, len: 1200, build: function (ctx) { var o = osc(ctx, "sine", 500), p = ctx.createStereoPanner(); p.pan.value = -0.4; o.connect(p); p.connect(ctx.destination); o.start(0); } };
  C.pan_stereo = { ch: 2, len: 1200, build: function (ctx) { var s = ctx.createBufferSource(); s.buffer = noiseBuf(ctx, 1200, 34, 2); var p = ctx.createStereoPanner(); p.pan.value = 0.7; s.connect(p); p.connect(ctx.destination); s.start(0); } };
  C.pan_stereo_left = { ch: 2, len: 1200, build: function (ctx) { var s = ctx.createBufferSource(); s.buffer = noiseBuf(ctx, 1200, 35, 2); var p = ctx.createStereoPanner(); p.pan.value = -0.25; s.connect(p); p.connect(ctx.destination); s.start(0); } };
  C.pan_ramp = { ch: 2, len: 2400, build: function (ctx) { var o = osc(ctx, "triangle", 400), p = ctx.createStereoPanner(); p.pan.setValueAtTime(-1, 0); p.pan.linearRampToValueAtTime(1, 0.05); o.connect(p); p.connect(ctx.destination); o.start(0); } };
  C.shaper = { ch: 1, len: 1200, build: function (ctx) { var o = osc(ctx, "sine", 300), g = ctx.createGain(), w = ctx.createWaveShaper(), c = new Float32Array(257); for (var i = 0; i < 257; i++) { var x = i / 128 - 1; c[i] = Math.tanh(3 * x) * 0.8; } w.curve = c; g.gain.value = 1.4; o.connect(g); g.connect(w); w.connect(ctx.destination); o.start(0); } };
  C.shaper_offset = { ch: 1, len: 1200, build: function (ctx) { var o = osc(ctx, "sine", 200), w = ctx.createWaveShaper(); w.curve = new Float32Array([0.5, 0.2, 0.9]); o.connect(w); w.connect(ctx.destination); o.start(0.005); o.stop(0.015); } };
  // ---- mixing
  C.mix_mono_stereo = { ch: 2, len: 1200, build: function (ctx) { var s = ctx.createBufferSource(); s.buffer = noiseBuf(ctx, 1200, 40, 2); var g = ctx.createGain(); g.gain.value = 0.3; s.connect(g); g.connect(ctx.destination); var o = osc(ctx, "sine", 700), h = ctx.createGain(); h.gain.value = 0.4; o.connect(h); h.connect(ctx.destination); s.start(0); o.start(0.003); } };
  C.mix_down = { ch: 1, len: 1200, build: function (ctx) { var s = ctx.createBufferSource(); s.buffer = noiseBuf(ctx, 1200, 41, 2); s.connect(ctx.destination); var o = osc(ctx, "square", 150), h = ctx.createGain(); h.gain.value = 0.2; o.connect(h); h.connect(ctx.destination); s.start(0); o.start(0); } };
  C.mix_fan = { ch: 1, len: 1200, build: function (ctx) { var o = osc(ctx, "sawtooth", 250), a = ctx.createGain(), b = ctx.createGain(), c = ctx.createGain(); a.gain.value = 0.5; b.gain.value = -0.2; c.gain.value = 0.9; o.connect(a); o.connect(b); a.connect(c); b.connect(c); o.connect(c); c.connect(ctx.destination); o.start(0); } };
  C.mix_disconnect = { ch: 1, len: 1200, build: function (ctx) { var o = osc(ctx, "sine", 600), p = osc(ctx, "sine", 900), g = ctx.createGain(); o.connect(g); p.connect(g); g.connect(ctx.destination); p.disconnect(g); p.connect(ctx.destination); o.disconnect(); o.connect(g); o.start(0); p.start(0); } };
  C.split_merge = { ch: 2, len: 1200, build: function (ctx) { var s = ctx.createBufferSource(); s.buffer = noiseBuf(ctx, 1200, 42, 2); var sp = ctx.createChannelSplitter(2), mg = ctx.createChannelMerger(2), g = ctx.createGain(); g.gain.value = 0.5; s.connect(sp); sp.connect(mg, 0, 1); sp.connect(g, 1); g.connect(mg, 0, 0); mg.connect(ctx.destination); s.start(0); } };
  C.chord = { ch: 1, len: 2400, build: function (ctx) { var m = ctx.createGain(); m.gain.value = 0.25; m.connect(ctx.destination); [261.63, 329.63, 392].forEach(function (f, i) { var o = osc(ctx, i === 1 ? "triangle" : "sawtooth", f); o.connect(m); o.start(i * 0.004); }); } };
  // ---- the compressor
  C.comp_default = { ch: 2, len: 9600, build: function (ctx) { var o = osc(ctx, "sawtooth", 220), g = ctx.createGain(), c = ctx.createDynamicsCompressor(); g.gain.setValueAtTime(0.05, 0); g.gain.setValueAtTime(1, 0.03); g.gain.setValueAtTime(0.1, 0.1); o.connect(g); g.connect(c); c.connect(ctx.destination); o.start(0); } };
  C.comp_set = { ch: 2, len: 9600, build: function (ctx) { var s = ctx.createBufferSource(); s.buffer = noiseBuf(ctx, 9600, 50, 2); var c = ctx.createDynamicsCompressor(); c.threshold.value = -40; c.knee.value = 10; c.ratio.value = 4; c.attack.value = 0.01; c.release.value = 0.05; s.connect(c); c.connect(ctx.destination); s.start(0.002); } };
  // ---- reverb
  C.convolve = { ch: 2, len: 4800, build: function (ctx) { var s = ctx.createBufferSource(); s.buffer = noiseBuf(ctx, 300, 60); var v = ctx.createConvolver(), ir = ctx.createBuffer(2, 2000, ctx.sampleRate); for (var c = 0; c < 2; c++) { var d = ir.getChannelData(c), n = noise(2000, 61 + c); for (var i = 0; i < 2000; i++) d[i] = n[i] * Math.exp(-i / 400); } v.buffer = ir; s.connect(v); v.connect(ctx.destination); s.start(0.001); } };
  C.convolve_raw = { ch: 1, len: 2400, build: function (ctx) { var s = ctx.createBufferSource(); s.buffer = noiseBuf(ctx, 500, 62); var v = ctx.createConvolver(); v.normalize = false; var ir = ctx.createBuffer(1, 700, ctx.sampleRate), d = ir.getChannelData(0), n = noise(700, 63); for (var i = 0; i < 700; i++) d[i] = n[i] * 0.05 * (1 - i / 700); v.buffer = ir; s.connect(v); v.connect(ctx.destination); s.start(0); } };
  // ---- the sounds pages make
  C.ui_beep = { ch: 2, len: 9600, build: function (ctx) { var o = ctx.createOscillator(), g = ctx.createGain(), t = 0.01; o.type = "sine"; o.frequency.setValueAtTime(880, t); g.gain.setValueAtTime(0.0001, t); g.gain.exponentialRampToValueAtTime(0.3, t + 0.01); g.gain.exponentialRampToValueAtTime(0.0001, t + 0.15); o.connect(g); g.connect(ctx.destination); o.start(t); o.stop(t + 0.16); } };
  C.game_shot = { ch: 2, len: 9600, build: function (ctx) { var o = ctx.createOscillator(), g = ctx.createGain(), t = 0.005; o.type = "square"; o.frequency.setValueAtTime(900, t); o.frequency.exponentialRampToValueAtTime(120, t + 0.12); g.gain.setValueAtTime(0.25, t); g.gain.linearRampToValueAtTime(0, t + 0.14); o.connect(g).connect(ctx.destination); o.start(t); o.stop(t + 0.15); } };
  C.game_blast = { ch: 2, len: 9600, build: function (ctx) { var s = ctx.createBufferSource(); s.buffer = noiseBuf(ctx, 9000, 70); var f = ctx.createBiquadFilter(), g = ctx.createGain(); f.type = "lowpass"; f.frequency.setValueAtTime(4000, 0); f.frequency.exponentialRampToValueAtTime(200, 0.15); g.gain.setValueAtTime(0.6, 0); g.gain.exponentialRampToValueAtTime(0.001, 0.18); s.connect(f); f.connect(g); g.connect(ctx.destination); s.start(0.002); } };
  C.game_coin = { ch: 2, len: 9600, build: function (ctx) { [988, 1319].forEach(function (f, i) { var o = ctx.createOscillator(), g = ctx.createGain(), t = 0.004 + i * 0.07; o.type = "square"; o.frequency.value = f; g.gain.setValueAtTime(0.2, t); g.gain.setTargetAtTime(0, t + 0.03, 0.03); o.connect(g); g.connect(ctx.destination); o.start(t); o.stop(t + 0.12); }); } };
  C.three_notes = { ch: 2, len: 19200, build: function (ctx) { [523.25, 783.99, 523.25].forEach(function (f, i) { var o = ctx.createOscillator(), g = ctx.createGain(), t = 0.01 + i * 0.12; o.type = "triangle"; o.frequency.value = f; g.gain.setValueAtTime(0, t); g.gain.linearRampToValueAtTime(0.4, t + 0.008); g.gain.setTargetAtTime(0, t + 0.06, 0.02); o.connect(g); g.connect(ctx.destination); o.start(t); o.stop(t + 0.115); }); } };
  // ---- what a script reads back once the sound is rendered (`after` gives numbers held to Chromium's too)
  function lin(db) { var o = new Float32Array(db.length); for (var i = 0; i < db.length; i++) o[i] = db[i] === -Infinity ? 0 : Math.pow(10, db[i] / 20); return o; }
  function heard(ctx, fft, smooth, stereo) {
    var s = ctx.createBufferSource(); s.buffer = noiseBuf(ctx, 4800, 81, stereo ? 2 : 1);
    var o = osc(ctx, "sawtooth", 1500), g = ctx.createGain(); g.gain.value = 0.3;
    var a = ctx.createAnalyser(); a.fftSize = fft; if (smooth !== undefined) a.smoothingTimeConstant = smooth;
    s.connect(g); o.connect(g); g.connect(a); a.connect(ctx.destination); s.start(0); o.start(0);
    ctx.__an = a;
  }
  C.an_time = { ch: 1, len: 4800, build: function (ctx) { heard(ctx, 1024); },
    after: function (ctx) { var d = new Float32Array(1024); ctx.__an.getFloatTimeDomainData(d); return d; } };
  C.an_time_stereo = { ch: 2, len: 4800, build: function (ctx) { heard(ctx, 512, undefined, true); },
    after: function (ctx) { var d = new Float32Array(512); ctx.__an.getFloatTimeDomainData(d); return d; } };
  C.an_time_bytes = { ch: 1, len: 4800, build: function (ctx) { heard(ctx, 256); },
    after: function (ctx) { var d = new Uint8Array(256), o = new Float32Array(256); ctx.__an.getByteTimeDomainData(d); for (var i = 0; i < 256; i++) o[i] = d[i] / 255; return o; } };
  C.an_freq = { ch: 1, len: 4800, build: function (ctx) { heard(ctx, 2048, 0); },
    after: function (ctx) { var d = new Float32Array(1024); ctx.__an.getFloatFrequencyData(d); return lin(d); } };
  C.an_freq_smooth = { ch: 1, len: 4800, build: function (ctx) { heard(ctx, 1024); },
    after: function (ctx) { var d = new Float32Array(512); ctx.__an.getFloatFrequencyData(d); return lin(d); } };
  C.an_freq_bytes = { ch: 1, len: 4800, build: function (ctx) { heard(ctx, 512, 0.5); },
    after: function (ctx) { var a = ctx.__an, d = new Uint8Array(256), o = new Float32Array(256); a.minDecibels = -90; a.maxDecibels = -20; a.getByteFrequencyData(d); for (var i = 0; i < 256; i++) o[i] = d[i] / 255; return o; } };
  C.bq_response = { ch: 1, len: 128, build: function (ctx) { var b = ctx.createBiquadFilter(); b.type = "peaking"; b.frequency.value = 1200; b.Q.value = 3; b.gain.value = 9; b.connect(ctx.destination); ctx.__bq = b; },
    after: function (ctx) {
      var n = 48, f = new Float32Array(n), m = new Float32Array(n), ph = new Float32Array(n), o = new Float32Array(2 * n), i;
      for (i = 0; i < n; i++) f[i] = 40 * Math.pow(2, i / 5.5);
      ctx.__bq.getFrequencyResponse(f, m, ph);
      for (i = 0; i < n; i++) { o[i] = m[i] / 4; o[n + i] = ph[i] / 4; }
      return o;
    } };
  return C;
})();
if (typeof module !== "undefined") module.exports = CASES;
