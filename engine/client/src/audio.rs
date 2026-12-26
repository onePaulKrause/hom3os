//! Sound, the parts every Web Audio node is made of: a render quantum of samples, an
//! oscillator's band-limited waves, and a parameter's timeline (setValueAtTime, the ramps,
//! setTargetAtTime, setValueCurveAtTime, the cancels), each computed the way Chromium's own
//! Web Audio computes it, down to the order of its float arithmetic where that is heard in an
//! oscillator's phase. The nodes and the graph are in audionode.rs, the mixer and the device in
//! sound.rs. The AUDIO check holds the whole of it to Chromium's renders, sample for sample
//! (docs/REFERENCE.md, Sound).
//!
//! Where a routine here follows Chromium's own step for step, Chromium's code is copyright The
//! Chromium Authors, Google Inc. and Apple Inc. under BSD terms:
//! THIRD_PARTY_NOTICES.md names the parts and has the terms.

use std::sync::Arc;

/// Frames rendered at a time (Web Audio's render quantum).
pub const Q: usize = 128;
pub const PI: f64 = std::f64::consts::PI;

// ------------------------------------------------------------------------------- buffers

/// One render quantum of sound, mono or stereo. `silent`: nothing in it (its samples are zero),
/// which nodes after it may take as leave to do nothing.
#[derive(Clone, Copy)]
pub struct Buf {
    pub ch: usize,
    pub silent: bool,
    pub d: [[f32; Q]; 2],
}

impl Buf {
    pub const fn new() -> Buf {
        Buf { ch: 1, silent: true, d: [[0.0; Q]; 2] }
    }

    pub fn zero(&mut self, ch: usize) {
        self.ch = ch.clamp(1, 2);
        self.silent = true;
        self.d = [[0.0; Q]; 2];
    }

    /// Adds `src` in, mixed to this buffer's channels: mono to both sides and stereo to mono as
    /// half of each ("speakers"), or channel for channel ("discrete").
    pub fn sum(&mut self, src: &Buf, discrete: bool) {
        if src.silent {
            return;
        }
        match (self.ch, src.ch) {
            (2, 1) => {
                for i in 0..Q {
                    self.d[0][i] += src.d[0][i];
                }
                if !discrete {
                    for i in 0..Q {
                        self.d[1][i] += src.d[0][i];
                    }
                }
            }
            (1, 2) => {
                if discrete {
                    for i in 0..Q {
                        self.d[0][i] += src.d[0][i];
                    }
                } else {
                    for i in 0..Q {
                        self.d[0][i] += 0.5 * src.d[0][i];
                    }
                    for i in 0..Q {
                        self.d[0][i] += 0.5 * src.d[1][i];
                    }
                }
            }
            _ => {
                for c in 0..self.ch.min(2) {
                    for i in 0..Q {
                        self.d[c][i] += src.d[c][i];
                    }
                }
            }
        }
        self.silent = false;
    }

    /// As one channel (a stereo buffer: half of each side).
    pub fn mono(&self) -> [f32; Q] {
        if self.ch < 2 {
            return self.d[0];
        }
        let mut m = [0.0f32; Q];
        for i in 0..Q {
            m[i] = 0.5 * self.d[0][i];
        }
        for i in 0..Q {
            m[i] += 0.5 * self.d[1][i];
        }
        m
    }
}

// ------------------------------------------------------------------------- a small FFT

/// In place, radix 2 (a power-of-two length): `inverse` runs e^{+i...}; no scaling either way.
pub fn fft(re: &mut [f64], im: &mut [f64], inverse: bool) {
    let n = re.len();
    if n < 2 {
        return;
    }
    let mut j = 0usize;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j |= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut len = 2;
    while len <= n {
        let ang = 2.0 * PI / len as f64 * if inverse { 1.0 } else { -1.0 };
        let (wr, wi) = (ang.cos(), ang.sin());
        let mut i = 0;
        while i < n {
            let (mut cr, mut ci) = (1.0f64, 0.0f64);
            for k in 0..len / 2 {
                let (a, b) = (i + k, i + k + len / 2);
                let (xr, xi) = (re[b] * cr - im[b] * ci, re[b] * ci + im[b] * cr);
                re[b] = re[a] - xr;
                im[b] = im[a] - xi;
                re[a] += xr;
                im[a] += xi;
                let t = cr * wr - ci * wi;
                ci = cr * wi + ci * wr;
                cr = t;
            }
            i += len;
        }
        len <<= 1;
    }
}

// ------------------------------------------------------------------- oscillator waves

/// An oscillator's wave as Chromium keeps it: the same period at 33 to 42 band limits (three to
/// the octave), each a table of 2048 to 16384 samples, with fewer partials the higher the note
/// so that none passes half the sample rate.
pub struct Wave {
    pub size: usize,
    tables: Vec<Vec<f32>>,
    lowest: f32,
    pub rate_scale: f32,
}

fn wave_size(rate: f64) -> usize {
    if rate <= 24000.0 {
        2048
    } else if rate <= 88200.0 {
        4096
    } else {
        16384
    }
}

impl Wave {
    /// From Fourier coefficients (real: cosines, imag: sines; index 0 unused), scaled to a peak
    /// of 1 unless told not to.
    pub fn new(real: &[f32], imag: &[f32], rate: f64, normalize: bool) -> Wave {
        let n = wave_size(rate);
        let half = n / 2;
        let ranges = (0.5 + 3.0 * (n as f64).log2()) as usize;
        let comps = real.len().min(imag.len()).min(half);
        let mut tables: Vec<Vec<f32>> = Vec::with_capacity(ranges);
        let mut scale = 0.5f32;
        for r in 0..ranges {
            let cull = (2.0f64).powf(-(r as f64 * 400.0) / 1200.0) as f32;
            let partials = (cull * half as f32) as usize;
            let keep = comps.min(partials + 1);
            let mut re = vec![0.0f64; n];
            let mut im = vec![0.0f64; n];
            for k in 1..keep {
                // x[j] = 2 * the sum over k of (real cos + imag sin): each bin and its mirror
                re[k] = real[k] as f64;
                im[k] = -(imag[k] as f64);
                re[n - k] = real[k] as f64;
                im[n - k] = imag[k] as f64;
            }
            fft(&mut re, &mut im, true);
            let mut t: Vec<f32> = re.iter().map(|v| *v as f32).collect();
            if normalize && r == 0 {
                let peak = t.iter().fold(0.0f32, |m, v| m.max(v.abs()));
                if peak != 0.0 {
                    scale = 1.0 / peak;
                }
            }
            for v in t.iter_mut() {
                *v *= scale;
            }
            tables.push(t);
        }
        Wave { size: n, tables, lowest: (rate / 2.0 / half as f64) as f32, rate_scale: (n as f64 / rate) as f32 }
    }

    /// One of the four named shapes, by its Fourier series.
    pub fn basic(shape: &str, rate: f64) -> Wave {
        let half = wave_size(rate) / 2;
        let real = vec![0.0f32; half];
        let mut imag = vec![0.0f32; half];
        for n in 1..half {
            let pf = 2.0 / (n as f32 * std::f32::consts::PI);
            imag[n] = match shape {
                "square" => {
                    if n & 1 == 1 {
                        2.0 * pf
                    } else {
                        0.0
                    }
                }
                "sawtooth" => pf * if n & 1 == 1 { 1.0 } else { -1.0 },
                "triangle" => {
                    if n & 1 == 1 {
                        2.0 * (pf * pf) * if ((n - 1) >> 1) & 1 == 1 { -1.0 } else { 1.0 }
                    } else {
                        0.0
                    }
                }
                _ => {
                    if n == 1 {
                        1.0
                    } else {
                        0.0
                    }
                }
            };
        }
        Wave::new(&real, &imag, rate, true)
    }

    /// The two tables a note of this frequency plays between (the one with more partials first)
    /// and how far toward the second. `by_ratio`: the frequency times the lowest note's inverse
    /// (as Chromium's four-at-a-time path has it) rather than divided by it.
    pub fn pick(&self, freq: f32, by_ratio: bool) -> (&[f32], &[f32], f32) {
        let f = freq.abs();
        let ratio = if f > 0.0 {
            if by_ratio {
                f * (1.0 / self.lowest)
            } else {
                f / self.lowest
            }
        } else {
            0.5
        };
        let cents = ratio.log2() * 1200.0;
        let last = (self.tables.len() - 1) as f32;
        let range = (1.0 + cents / 400.0).max(0.0).min(last);
        let i1 = range as usize;
        let i2 = if i1 < self.tables.len() - 1 { i1 + 1 } else { i1 };
        (&self.tables[i1], &self.tables[i2], range - i1 as f32)
    }
}

/// A sample of the wave at a read position (in table samples) between its two band limits, as
/// Chromium reads it one at a time: between neighbours in a line for all but the slowest notes,
/// which take three or five points (Lagrange).
pub fn wave_read(pos: f64, incr: f32, mask: usize, factor: f32, higher: &[f32], lower: &[f32]) -> f32 {
    let i0 = pos as usize;
    let (mut hi, mut lo) = (0.0f64, 0.0f64);
    if incr >= 0.3 {
        let (a, b) = (i0 & mask, (i0 + 1) & mask);
        let f = (pos as f32 - a as f32) as f64;
        hi = (1.0 - f) * higher[a] as f64 + f * higher[b] as f64;
        lo = (1.0 - f) * lower[a] as f64 + f * lower[b] as f64;
    } else if incr >= 0.16 {
        let t = pos - i0 as f64;
        let w = [0.5 * t * (t - 1.0), 1.0 - t * t, 0.5 * t * (t + 1.0)];
        for (k, wk) in w.iter().enumerate() {
            let idx = (i0 + mask + k) & mask;
            hi += wk * higher[idx] as f64;
            lo += wk * lower[idx] as f64;
        }
    } else {
        let t = pos - i0 as f64;
        let t2 = t * t;
        let w = [
            t * (t2 - 1.0) * (t - 2.0) / 24.0,
            -t * (t - 1.0) * (t2 - 4.0) / 6.0,
            (t2 - 1.0) * (t2 - 4.0) / 4.0,
            -t * (t + 1.0) * (t2 - 4.0) / 6.0,
            t * (t2 - 1.0) * (t + 2.0) / 24.0,
        ];
        for (k, wk) in w.iter().enumerate() {
            let idx = (i0 + mask - 1 + k) & mask;
            hi += wk * higher[idx] as f64;
            lo += wk * lower[idx] as f64;
        }
    }
    ((1.0 - factor) as f64 * hi + factor as f64 * lo) as f32
}

// --------------------------------------------------------------------------- parameters

/// The kinds of scheduled change (an AudioParam's automation events). CurveEnd: the value a
/// curve leaves behind; Cancel: where cancelAndHoldAtTime stopped what was under way.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum K {
    Set,
    Lin,
    Exp,
    Target,
    Curve,
    CurveEnd,
    Cancel,
}

#[derive(Clone)]
struct Ev {
    k: K,
    v: f32,
    t: f64,
    tc: f64,
    dur: f64,
    curve: Arc<Vec<f32>>,
    /// a curve's points for each second
    pps: f64,
    end_v: f32,
    /// a cancel: the ramp it cut short (its kind, where it was going, and when)
    saved: Option<(K, f32, f64)>,
    has_cancelled: bool,
    /// not yet seen by a render: one in the past is moved to the time of the render that first sees it
    fresh: bool,
}

impl Ev {
    fn of(k: K, v: f32, t: f64) -> Ev {
        Ev { k, v, t, tc: 0.0, dur: 0.0, curve: Arc::new(Vec::new()), pps: 0.0, end_v: 0.0, saved: None, has_cancelled: false, fresh: true }
    }
}

/// 1 - e^(-1/(rate * time constant)): how far a setTargetAtTime moves in one frame.
fn discrete_tc(tc: f64, rate: f64) -> f64 {
    1.0 - (-1.0 / (rate * tc)).exp()
}

/// Whether a setTargetAtTime has arrived (ten time constants on, or as near as makes no difference).
fn target_done(value: f32, target: f32, now: f64, start: f64, tc: f64) -> bool {
    if now > start + 10.0 * tc {
        return true;
    }
    if target == 0.0 && value.abs() < 1e-20 {
        return true;
    }
    target != 0.0 && (target - value).abs() < 4.539_993e-5 * value.abs()
}

fn curve_at(t: f64, t1: f64, dur: f64, curve: &[f32]) -> f32 {
    let n = curve.len();
    if n == 0 {
        return 0.0;
    }
    let x = (n - 1) as f64 / dur * (t - t1);
    let k = (x.max(0.0) as usize).min(n - 1);
    let k1 = (k + 1).min(n - 1);
    let delta = ((x - k as f64).min(1.0)) as f32;
    curve[k] + (curve[k1] - curve[k]) * delta
}

fn fill_to(out: &mut [f32], v: f32, to: usize, mut wi: usize) -> usize {
    while wi < to {
        out[wi] = v;
        wi += 1;
    }
    wi
}

/// A node's parameter (an AudioParam): its value, its range, the changes scheduled for it and
/// the node outputs connected to it.
pub struct Param {
    pub name: &'static str,
    value: f32,
    default: f32,
    min: f32,
    max: f32,
    pub arate: bool,
    evs: Vec<Ev>,
    /// (node, output) connected to this parameter
    pub ins: Vec<(u32, u8)>,
}

impl Param {
    pub fn new(name: &'static str, value: f32, min: f32, max: f32, arate: bool) -> Param {
        Param { name, value, default: value, min, max, arate, evs: Vec::new(), ins: Vec::new() }
    }

    /// The value as it stands (the last one computed, or set).
    pub fn value(&self) -> f32 {
        self.value
    }

    pub fn set_max(&mut self, max: f32) {
        self.max = max;
    }

    fn put(&mut self, e: Ev) {
        // a first ramp starts from the value now, at the time the next render sees it
        if self.evs.is_empty() && (e.k == K::Lin || e.k == K::Exp) {
            self.evs.push(Ev::of(K::Set, self.value, 0.0));
        }
        // after every change at or before its time; one of the same kind at the same time is replaced
        if let Some(i) = self.evs.iter().position(|x| x.t == e.t && x.k == e.k && e.k != K::Cancel) {
            self.evs[i] = e;
            return;
        }
        let t = e.t;
        let at = self.evs.partition_point(|x| x.t <= t);
        self.evs.insert(at, e);
    }

    /// One call from a page: "v" the value set outright, "s" setValueAtTime, "l" and "e" the
    /// ramps, "t" setTargetAtTime, "c" setValueCurveAtTime (the curve given beside), "x"
    /// cancelScheduledValues, "h" cancelAndHoldAtTime. `now`: the context's time.
    pub fn automate(&mut self, op: &str, a: &[f64], curve: &[f32], now: f64) {
        let t_of = |i: usize| a.get(i).copied().unwrap_or(0.0).max(0.0);
        match op {
            "v" => {
                // the value set outright is also a setValueAtTime now, as Chromium keeps it
                self.value = (a.first().copied().unwrap_or(0.0) as f32).clamp(self.min, self.max);
                let v = self.value;
                self.put(Ev::of(K::Set, v, now.max(0.0)));
            }
            "s" => self.put(Ev::of(K::Set, a.first().copied().unwrap_or(0.0) as f32, t_of(1))),
            "l" => self.put(Ev::of(K::Lin, a.first().copied().unwrap_or(0.0) as f32, t_of(1))),
            "e" => self.put(Ev::of(K::Exp, a.first().copied().unwrap_or(0.0) as f32, t_of(1))),
            "t" => {
                let tc = a.get(2).copied().unwrap_or(0.0).max(0.0);
                let v = a.first().copied().unwrap_or(0.0) as f32;
                if tc == 0.0 {
                    // no time constant: there at once
                    self.put(Ev::of(K::Set, v, t_of(1)));
                } else {
                    let mut e = Ev::of(K::Target, v, t_of(1));
                    e.tc = tc;
                    self.put(e);
                }
            }
            "c" => {
                let (t, dur) = (t_of(0), a.get(1).copied().unwrap_or(0.0));
                if curve.len() < 2 || dur <= 0.0 {
                    return;
                }
                let last = curve[curve.len() - 1];
                let mut e = Ev::of(K::Curve, 0.0, t);
                e.dur = dur;
                e.pps = (curve.len() - 1) as f64 / dur;
                e.end_v = last;
                e.curve = Arc::new(curve.to_vec());
                self.put(e);
                self.put(Ev::of(K::CurveEnd, last, t + dur));
            }
            "x" => {
                // everything from t on goes, and a curve that t falls inside goes whole
                let t = t_of(0);
                if let Some(i) = self.evs.iter().position(|e| e.t >= t || (e.k == K::Curve && e.t <= t && e.t + e.dur > t)) {
                    self.evs.truncate(i);
                }
            }
            "h" => self.cancel_hold(t_of(0)),
            _ => {}
        }
    }

    /// cancelAndHoldAtTime: everything after `t` goes; what was under way at `t` stops there
    /// and its value then is held.
    fn cancel_hold(&mut self, t: f64) {
        let mut i = 0;
        while i < self.evs.len() && self.evs[i].t <= t {
            i += 1;
        }
        let mut cut = i;
        if i > 0 && (self.evs[i - 1].k == K::Target || self.evs[i - 1].k == K::Curve) {
            cut = i - 1;
        } else if i >= self.evs.len() {
            return;
        }
        let ce = self.evs[cut].clone();
        let mut new_ev: Option<Ev> = None;
        let mut new_set: Option<Ev> = None;
        match ce.k {
            K::Lin | K::Exp => {
                let mut e = Ev::of(K::Cancel, 0.0, t);
                e.saved = Some((ce.k, ce.v, ce.t));
                new_ev = Some(e);
            }
            K::Target => {
                if ce.t < t {
                    cut += 1;
                    new_ev = Some(Ev::of(K::Cancel, 0.0, t));
                }
            }
            K::Curve => {
                if ce.t < t {
                    if t > ce.t + ce.dur {
                        cut += 1;
                    } else {
                        // the curve as far as t (at its own pace), then the value it had there
                        let end_v = curve_at(t, ce.t, ce.dur, &ce.curve);
                        let mut e = ce.clone();
                        e.dur = t - ce.t;
                        e.end_v = end_v;
                        e.fresh = true;
                        new_ev = Some(e);
                        new_set = Some(Ev::of(K::Set, end_v, t));
                    }
                }
            }
            _ => {}
        }
        if cut < self.evs.len() {
            self.evs.truncate(cut);
        }
        if let Some(e) = new_ev {
            let at = self.evs.partition_point(|x| x.t <= e.t);
            self.evs.insert(at, e);
            if let Some(s) = new_set {
                let at = self.evs.partition_point(|x| x.t <= s.t);
                self.evs.insert(at, s);
            }
        }
    }

    /// Whether this quantum needs the timeline frame by frame, as Chromium decides it: not while
    /// a first set, target or curve is still ahead of the quantum; with two changes or more,
    /// yes; with one alone, only while it is still to come or under way (a lone set in the
    /// past is a constant: the value is taken once for the quantum).
    pub fn has_values(&self, frame: u64, rate: f64) -> bool {
        let Some(e) = self.evs.first() else { return false };
        let now = frame as f64 / rate;
        if e.t > (frame + Q as u64) as f64 / rate && matches!(e.k, K::Target | K::Set | K::Curve) {
            return false;
        }
        if self.evs.len() >= 2 {
            return true;
        }
        match e.k {
            K::Target => e.t <= (frame + Q as u64) as f64 / rate,
            K::Curve => e.t <= now && now < e.t + e.dur,
            _ => e.t >= now,
        }
    }

    /// The timeline's values for frames `start`..`end` into `out` (as many as it holds), from
    /// `default` where no change reaches; the last value computed is returned. `crate_`: how
    /// often a value is taken (the sample rate, or the rate of quanta for one value a quantum).
    fn timeline(&mut self, start: u64, end: u64, default: f32, out: &mut [f32], rate: f64, crate_: f64) -> f32 {
        let n = out.len();
        if self.evs.is_empty() || end as f64 / rate <= self.evs[0].t {
            fill_to(out, default, n, 0);
            return default;
        }
        let now = start as f64 / rate;
        // changes asked for in the past happen now
        if self.evs.iter().any(|e| e.fresh) {
            let mut moved = false;
            for e in self.evs.iter_mut() {
                if e.fresh {
                    e.fresh = false;
                    if e.t < now {
                        e.t = now;
                        moved = true;
                    }
                }
            }
            if moved {
                self.evs.sort_by(|a, b| a.t.partial_cmp(&b.t).unwrap_or(std::cmp::Ordering::Equal));
            }
        }
        let mut default_value = default;
        // every change is behind: the value stands, and the list is forgotten
        {
            let last = &self.evs[self.evs.len() - 1];
            if last.t + 1.5 * Q as f64 / rate < now {
                let mut clear = true;
                if last.k == K::Target {
                    if target_done(default_value, last.v, now, last.t, last.tc) {
                        default_value = last.v;
                    } else {
                        clear = false;
                    }
                }
                if clear {
                    self.evs.clear();
                    fill_to(out, default_value, n, 0);
                    return default_value;
                }
            }
        }
        let mut cf = start;
        let mut wi = 0usize;
        {
            let t0 = self.evs[0].t;
            if t0 > start as f64 / rate {
                let mut fe = end;
                let ff = (t0 * rate).ceil();
                if end as f64 > ff {
                    fe = ff as u64;
                }
                let ft = (fe.saturating_sub(start) as usize).min(n);
                wi = fill_to(out, default_value, ft, wi);
                cf += ft as u64;
            }
        }
        let mut value = default_value;
        let mut last_skipped = 0usize;
        let count = self.evs.len();
        let mut i = 0usize;
        while i < count && wi < n {
            let has_next = i + 1 < count;
            // a change already overtaken by the next one is passed over (a set within the last
            // frame is not: it must still be heard)
            if has_next && cf as f64 > self.evs[i + 1].t * rate {
                let ef = self.evs[i].t * rate;
                if !(self.evs[i].k == K::Set && ef <= cf as f64 && (cf as f64) < ef + 1.0) {
                    last_skipped = i;
                    i += 1;
                    continue;
                }
            }
            let mut next_k = if has_next { Some(self.evs[i + 1].k) } else { None };
            // a target followed by a ramp: the ramp starts from wherever the target has reached
            if self.evs[i].k == K::Target && matches!(next_k, Some(K::Lin) | Some(K::Exp)) {
                let (tv, tt, ttc) = (self.evs[i].v, self.evs[i].t, self.evs[i].tc);
                if (2.0 * rate * tt - 2.0 * cf as f64 + 1.0).abs() <= 1.0 {
                    value = (tv as f64 + (value - tv) as f64 * (-(cf as f64 / rate - tt) / ttc).exp()) as f32;
                } else {
                    value += (tv - value) * discrete_tc(ttc, crate_) as f32;
                }
                let mut s = Ev::of(K::Set, value, cf as f64 / rate);
                s.fresh = false;
                self.evs[i] = s;
            }
            let value1 = self.evs[i].v;
            let time1 = self.evs[i].t;
            let mut value2 = if has_next { self.evs[i + 1].v } else { value1 };
            let mut time2 = if has_next { self.evs[i + 1].t } else { end as f64 / rate + 1.0 };
            // a cancelled ramp runs as itself up to where it was cancelled
            if has_next && self.evs[i + 1].k == K::Cancel {
                if let Some((sk, sv, st)) = self.evs[i + 1].saved {
                    if matches!(self.evs[i].k, K::Cancel | K::Lin | K::Exp | K::CurveEnd | K::Set) {
                        time2 = self.evs[i + 1].t;
                        next_k = Some(sk);
                        if self.evs[i + 1].has_cancelled {
                            value2 = self.evs[i + 1].v;
                        } else {
                            let ct = self.evs[i + 1].t;
                            value2 = if sk == K::Lin {
                                (value1 as f64 + (sv - value1) as f64 * (ct - time1) / (st - time1)) as f32
                            } else if value1 == 0.0 || value1.is_sign_negative() != sv.is_sign_negative() {
                                value1
                            } else {
                                (value1 as f64 * ((sv / value1) as f64).powf((ct - time1) / (st - time1))) as f32
                            };
                            self.evs[i + 1].v = value2;
                            self.evs[i + 1].has_cancelled = true;
                        }
                    }
                }
            }
            let mut fe = end;
            if end as f64 > time2 * rate {
                fe = (time2 * rate).ceil() as u64;
            }
            let ft = (fe.saturating_sub(start) as usize).min(n);
            match next_k {
                Some(K::Lin) => {
                    let delta_time = time2 - time1;
                    if delta_time < f32::EPSILON as f64 {
                        // no time to ramp in: there at once
                        value = value2;
                        wi = fill_to(out, value, ft, wi);
                        cf = fe;
                    } else {
                        let k = (1.0 / delta_time) as f32;
                        let vd = value2 - value1;
                        if ft > wi {
                            // four at a time, each a running sum, as Chromium's does
                            let inv = (1.0 / rate) as f32;
                            let base = (cf as f64 / rate - time1) as f32;
                            let kd = k * vd;
                            let mut lane = [0.0f32; 4];
                            for (m, l) in lane.iter_mut().enumerate() {
                                *l = (inv * m as f32 + base) * kd + value1;
                            }
                            let inc = (4.0 / rate * k as f64 * vd as f64) as f32;
                            let trunc = wi + ((ft - wi) / 4) * 4;
                            cf += (trunc - wi) as u64;
                            while wi < trunc {
                                for (m, l) in lane.iter_mut().enumerate() {
                                    out[wi + m] = *l;
                                    *l += inc;
                                }
                                wi += 4;
                            }
                        }
                        if wi >= 1 {
                            value = out[wi - 1];
                        }
                        while wi < ft {
                            let x = ((cf as f64 / rate - time1) * k as f64) as f32;
                            value = value1 + x * vd;
                            out[wi] = value;
                            wi += 1;
                            cf += 1;
                        }
                    }
                }
                Some(K::Exp) => {
                    if value1 * value2 <= 0.0 || time1 >= time2 {
                        // through or from zero there is no such ramp: the value stays
                        value = value1;
                        wi = fill_to(out, value, ft, wi);
                    } else {
                        let delta_time = time2 - time1;
                        let frames = delta_time * rate;
                        // each frame the value times one factor, the running product kept in
                        // double precision within the quantum (Chromium's own arithmetic: an
                        // oscillator swept this way keeps its phase to the sample)
                        let ratio = value2 as f64 / value1 as f64;
                        let mult = ratio.powf(1.0 / frames);
                        value = (value1 as f64 * ratio.powf((cf as f64 / rate - time1) / delta_time)) as f32;
                        let mut acc = value as f64;
                        while wi < ft {
                            out[wi] = acc as f32;
                            acc *= mult;
                            cf += 1;
                            wi += 1;
                        }
                        if wi >= 1 {
                            value = out[wi - 1];
                        }
                        if cf as f64 > time2 * rate - 0.5 {
                            value = value2;
                        }
                    }
                }
                _ => match self.evs[i].k {
                    K::Set | K::Lin | K::Exp | K::CurveEnd => {
                        cf = fe;
                        value = self.evs[i].v;
                        wi = fill_to(out, value, ft, wi);
                    }
                    K::Cancel => {
                        // what was under way is held where it was: one frame on from the last
                        // value when a target was cut and this is where the cut begins
                        if self.evs[i].has_cancelled {
                            // (a ramp that was cut: the value it had reached where it was cut)
                            value = self.evs[i].v;
                        } else if i >= 1 && self.evs[i - 1].k == K::Target {
                            let cancel_frame = time1 * rate;
                            if cancel_frame <= cf as f64 && (cf as f64) < cancel_frame + 1.0 {
                                let (tv, ttc) = (self.evs[i - 1].v, self.evs[i - 1].tc);
                                value += (tv - value) * discrete_tc(ttc, crate_) as f32;
                            }
                        }
                        wi = fill_to(out, value, ft, wi);
                        cf = fe;
                    }
                    K::Target => {
                        let target = value1;
                        let tc = self.evs[i].tc as f32;
                        let dtc = discrete_tc(tc as f64, crate_) as f32;
                        let rsf = time1 * rate;
                        if rsf <= cf as f64 && (cf as f64) < rsf + 1.0 {
                            value = (target as f64 + (value - target) as f64 * (-(cf as f64 / rate - time1) / tc as f64).exp()) as f32;
                        } else {
                            value += (target - value) * dtc;
                        }
                        if target_done(value, target, cf as f64 / rate, time1, tc as f64) {
                            cf += ft.saturating_sub(wi) as u64;
                            wi = fill_to(out, target, ft, wi);
                        } else {
                            if ft > wi {
                                let c0 = dtc;
                                let c1 = c0 * (2.0 - c0);
                                let c2 = c0 * ((c0 - 3.0) * c0 + 3.0);
                                let c3 = c0 * (c0 * ((4.0 - c0) * c0 - 6.0) + 4.0);
                                let trunc = wi + ((ft - wi) / 4) * 4;
                                while wi < trunc {
                                    let delta = target - value;
                                    out[wi] = value + delta * 0.0;
                                    out[wi + 1] = value + delta * c0;
                                    out[wi + 2] = value + delta * c1;
                                    out[wi + 3] = value + delta * c2;
                                    value += delta * c3;
                                    wi += 4;
                                }
                            }
                            while wi < ft {
                                out[wi] = value;
                                value += (target - value) * dtc;
                                wi += 1;
                            }
                            if wi >= 1 {
                                value = out[wi - 1];
                            }
                            cf = fe;
                        }
                    }
                    K::Curve => {
                        let curve = self.evs[i].curve.clone();
                        let np = curve.len();
                        let (dur, end_v, cppf) = (self.evs[i].dur, self.evs[i].end_v, self.evs[i].pps / rate);
                        if np == 0 || dur <= 0.0 {
                            cf = fe;
                            wi = fill_to(out, value, ft, wi);
                        } else {
                            let next_ft = ft;
                            let curve_end = (rate * (time1 + dur)).ceil();
                            let cfe = if end as f64 > curve_end { curve_end as u64 } else { end };
                            let cft = (if cfe < start { 0 } else { (cfe - start) as usize }).min(n);
                            let mut cvi = 0.0f64;
                            if time1 < cf as f64 / rate {
                                cvi = cppf * (cf as f64 - time1 * rate);
                            }
                            let mut k = 0usize;
                            if cft > wi {
                                let (vc, vp, nm1) = (cvi as f32, cppf as f32, (np - 1) as f32);
                                let steps = ((cft - wi) / 4) * 4;
                                let trunc = wi + steps;
                                let mut vk = [0.0f32, 1.0, 2.0, 3.0];
                                while wi < trunc {
                                    for (m, kk) in vk.iter_mut().enumerate() {
                                        let cur = vc + *kk * vp;
                                        *kk += 4.0;
                                        let i0 = cur.min(nm1) as usize;
                                        let i1 = (cur + 1.0).min(nm1) as usize;
                                        let delta = (cur - i0 as f32).min(1.0);
                                        out[wi + m] = curve[i0] + (curve[i1] - curve[i0]) * delta;
                                    }
                                    wi += 4;
                                }
                                k = steps;
                            }
                            if wi >= 1 {
                                value = out[wi - 1];
                            }
                            while wi < cft {
                                let cur = cvi + k as f64 * cppf;
                                let i0 = if cur < np as f64 { cur as usize } else { np - 1 };
                                let i1 = (i0 + 1).min(np - 1);
                                let delta = (cur - i0 as f64).min(1.0);
                                value = (curve[i0] as f64 + (curve[i1] - curve[i0]) as f64 * delta) as f32;
                                out[wi] = value;
                                wi += 1;
                                k += 1;
                            }
                            // past the curve's end and before the next change: its last value
                            if wi < next_ft {
                                value = end_v;
                                wi = fill_to(out, value, next_ft, wi);
                            }
                            cf += next_ft as u64;
                        }
                    }
                },
            }
            i += 1;
        }
        // changes long passed are forgotten (the last two passed stay)
        if last_skipped > 1 {
            let cut = (last_skipped - 1).min(self.evs.len().saturating_sub(1));
            self.evs.drain(0..cut);
        }
        fill_to(out, value, n, wi);
        out[n - 1]
    }

    /// One value for the quantum that starts at `frame` (a k-rate parameter, or one with no
    /// automation under way): the timeline's there, and with it the first sample of what is
    /// connected.
    pub fn final_value(&mut self, frame: u64, rate: f64, conn: Option<&[f32; Q]>) -> f32 {
        let mut v = self.value;
        if !self.evs.is_empty() && frame as f64 / rate >= self.evs[0].t {
            let mut one = [0.0f32; 1];
            let d = self.value;
            v = self.timeline(frame, frame + 1, d, &mut one, rate, rate / Q as f64);
        }
        self.value = v.clamp(self.min, self.max);
        if let Some(c) = conn {
            v += c[0];
            if v.is_nan() {
                v = self.default;
            }
            v = v.clamp(self.min, self.max);
        }
        v
    }

    /// The quantum's values, frame by frame (an a-rate parameter), or the one value in every
    /// frame (k-rate); what is connected is added in, and the sum held to the range.
    pub fn values(&mut self, frame: u64, rate: f64, conn: Option<&[f32; Q]>, out: &mut [f32; Q]) {
        if self.arate {
            let d = self.value;
            let last = self.timeline(frame, frame + Q as u64, d, &mut out[..], rate, rate);
            for o in out.iter_mut() {
                *o = o.clamp(self.min, self.max);
            }
            self.value = last.clamp(self.min, self.max);
            if let Some(c) = conn {
                for i in 0..Q {
                    out[i] += c[i];
                    if out[i].is_nan() {
                        out[i] = self.default;
                    }
                    out[i] = out[i].clamp(self.min, self.max);
                }
            }
        } else {
            let v = self.final_value(frame, rate, conn);
            for o in out.iter_mut() {
                *o = v;
            }
        }
    }
}
