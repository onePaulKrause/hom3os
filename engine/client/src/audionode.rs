//! Sound: the Web Audio nodes and one context's graph of them, rendered 128 frames at a time
//! as Chromium renders it: the destination pulls what is connected to it, each node once a
//! quantum; a node in a loop is heard a quantum late; a node with nothing coming in falls
//! silent once its tail has passed. Each node's arithmetic follows Chromium's own (the AUDIO
//! check holds the renders to Chromium's). Not built: 3D panning, IIR filters, oversampled
//! shaping, script and worklet nodes (docs/REFERENCE.md, Sound).
//!
//! Where a routine here follows Chromium's own step for step, Chromium's code is copyright The
//! Chromium Authors, Google Inc. and Apple Inc. under BSD terms:
//! THIRD_PARTY_NOTICES.md names the parts and has the terms.

use std::collections::HashMap;
use std::sync::Arc;

use crate::audio::{fft, wave_read, Buf, Param, Wave, PI, Q};
use crate::audiofile::Pcm;

const FMAX: f32 = f32::MAX;

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Max,
    Clamped,
    Explicit,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Play {
    Unscheduled,
    Scheduled,
    Playing,
    Finished,
}

/// When a source plays (start() and stop()).
struct Sched {
    state: Play,
    start: f64,
    end: Option<f64>,
}

struct Osc {
    wave: Arc<Wave>,
    vri: f64,
}

struct BufSrc {
    buf: Option<Arc<Pcm>>,
    looping: bool,
    loop_start: f64,
    loop_end: f64,
    /// where in the buffer playing is (frames), and how much of it has been played
    pos: f64,
    elapsed: f64,
    begun: bool,
    entered: bool,
    /// start(when, offset, duration): the offset and the duration in seconds
    offset: f64,
    dur: Option<f64>,
    /// the offset is taken to the nearest frame (a source started at its own speed plays the
    /// buffer's samples exactly)
    whole: bool,
}

struct Biquad {
    typ: u8,
    /// x1, x2, y1, y2 for each channel
    st: [[f64; 4]; 2],
    tail: f64,
}

struct Delay {
    max: f64,
    buf: [Vec<f32>; 2],
    w: usize,
}

struct Shaper {
    curve: Option<Arc<Vec<f32>>>,
}

/// The dynamics compressor's state (Chromium's, in single precision as it keeps it).
struct Comp {
    detector_average: f32,
    compressor_gain: f32,
    metering_gain: f32,
    metering_release_k: f32,
    max_attack_diff_db: f32,
    pre: [Vec<f32>; 2],
    pre_r: usize,
    pre_w: usize,
    last_pre_frames: usize,
    db_threshold: f32,
    db_knee: f32,
    ratio: f32,
    slope: f32,
    linear_threshold: f32,
    knee_threshold: f32,
    db_knee_threshold: f32,
    db_yknee_threshold: f32,
    knee: f32,
}

/// An impulse response ready to convolve with: cut into 128-sample parts, each as its spectrum.
pub struct Kernel {
    /// for each channel of the response: its parts' spectra (129 bins each: real, imaginary)
    parts: Vec<Vec<Vec<(f32, f32)>>>,
    pub frames: usize,
}

struct ConvEng {
    /// the spectra of the last windows of input, newest at `pos`
    x: Vec<Vec<(f32, f32)>>,
    pos: usize,
    prev: [f32; Q],
}

struct Conv {
    kernel: Option<Arc<Kernel>>,
    eng: [ConvEng; 2],
}

struct Analyser {
    ring: Vec<f32>,
    w: usize,
    smooth: Vec<f32>,
}

enum Kind {
    Dest,
    Gain,
    Osc(Osc),
    Const,
    BufSrc(BufSrc),
    Biquad(Biquad),
    Delay(Delay),
    Pan,
    Shaper(Shaper),
    Comp(Box<Comp>),
    Conv(Box<Conv>),
    Split,
    Merge,
    Analyser(Box<Analyser>),
    /// an audio element's sound brought into the graph (its number in the mixer)
    Media(u32),
    /// a node not built that sound passes through unchanged (a 3D panner, an IIR filter)
    Pass,
    /// a node not built that would make its own sound (a script processor, a worklet): silence
    Mute,
}

struct Node {
    kind: Kind,
    /// for each input: the (node, output) connected to it
    ins: Vec<Vec<(u32, u8)>>,
    /// where this node's outputs go: (node, input or parameter there, which output, 1 for a parameter)
    to: Vec<(u32, u8, u8, u8)>,
    params: Vec<Param>,
    n_out: usize,
    ch_count: usize,
    mode: Mode,
    discrete: bool,
    sched: Sched,
    last_non_silent: f64,
    stamp: u64,
    released: bool,
    inbuf: Vec<Buf>,
    outbuf: Vec<Buf>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum State {
    Running,
    Suspended,
    Closed,
}

/// One AudioContext (or OfflineAudioContext): its nodes and how far it has rendered.
pub struct Ctx {
    pub rate: f64,
    pub frame: u64,
    pub channels: usize,
    pub offline: bool,
    pub length: usize,
    pub state: State,
    nodes: HashMap<u32, Box<Node>>,
    outs: HashMap<u32, Vec<Buf>>,
    stamp: u64,
    /// sources that ended since last asked (their numbers), for the page's "ended" events
    pub ended: Vec<u32>,
    finished: Vec<u32>,
    /// nodes that take their input whether or not anything listens to them (analysers)
    auto: Vec<u32>,
    /// this quantum of each audio element routed into the graph
    pub media_in: HashMap<u32, Buf>,
    /// frames rendered with nothing at all sounding (the mixer rests a context that stays so)
    pub quiet: u64,
}

/// The first frame at or after a time. A time within a 2048th of a frame of one counts as
/// that frame (Chromium's rule for when a source starts and stops: a time meant to fall on a
/// frame does, whatever the arithmetic that made it).
fn frame_up(t: f64, rate: f64) -> u64 {
    let f = ((t * rate * 1024.0).round() / 1024.0).ceil();
    if f <= 0.0 {
        0
    } else if f >= 1.8e19 {
        u64::MAX
    } else {
        f as u64
    }
}

fn db_to_lin(db: f32) -> f32 {
    10.0f32.powf(0.05 * db)
}

fn lin_to_db(x: f32) -> f32 {
    20.0 * x.log10()
}

/// A biquad's coefficients (b0, b1, b2, a1, a2), as Chromium derives them for each filter type.
/// `f`: the frequency as a fraction of half the sample rate; `q` and `gain` as the node has them.
fn biquad_coef(typ: u8, f: f64, q: f64, gain: f64) -> [f64; 5] {
    let norm = |b0: f64, b1: f64, b2: f64, a0: f64, a1: f64, a2: f64| {
        let inv = 1.0 / a0;
        [b0 * inv, b1 * inv, b2 * inv, a1 * inv, a2 * inv]
    };
    match typ {
        // lowpass (q in decibels)
        0 => {
            let c = f.clamp(0.0, 1.0);
            if c == 1.0 {
                norm(1.0, 0.0, 0.0, 1.0, 0.0, 0.0)
            } else if c > 0.0 {
                let res = 10.0f64.powf(q / 20.0);
                let theta = PI * c;
                let alpha = theta.sin() / (2.0 * res);
                let cosw = theta.cos();
                let beta = (1.0 - cosw) / 2.0;
                norm(beta, 2.0 * beta, beta, 1.0 + alpha, -2.0 * cosw, 1.0 - alpha)
            } else {
                norm(0.0, 0.0, 0.0, 1.0, 0.0, 0.0)
            }
        }
        // highpass
        1 => {
            let c = f.clamp(0.0, 1.0);
            if c == 1.0 {
                norm(0.0, 0.0, 0.0, 1.0, 0.0, 0.0)
            } else if c > 0.0 {
                let res = 10.0f64.powf(q / 20.0);
                let theta = PI * c;
                let alpha = theta.sin() / (2.0 * res);
                let cosw = theta.cos();
                let beta = (1.0 + cosw) / 2.0;
                norm(beta, -2.0 * beta, beta, 1.0 + alpha, -2.0 * cosw, 1.0 - alpha)
            } else {
                norm(1.0, 0.0, 0.0, 1.0, 0.0, 0.0)
            }
        }
        // bandpass
        2 => {
            let fr = f.max(0.0);
            let q = q.max(0.0);
            if fr > 0.0 && fr < 1.0 {
                let w0 = PI * fr;
                if q > 0.0 {
                    let alpha = w0.sin() / (2.0 * q);
                    let k = w0.cos();
                    norm(alpha, 0.0, -alpha, 1.0 + alpha, -2.0 * k, 1.0 - alpha)
                } else {
                    norm(1.0, 0.0, 0.0, 1.0, 0.0, 0.0)
                }
            } else {
                norm(0.0, 0.0, 0.0, 1.0, 0.0, 0.0)
            }
        }
        // lowshelf
        3 => {
            let fr = f.clamp(0.0, 1.0);
            let a = 10.0f64.powf(gain / 40.0);
            if fr == 1.0 {
                norm(a * a, 0.0, 0.0, 1.0, 0.0, 0.0)
            } else if fr > 0.0 {
                let w0 = PI * fr;
                let alpha = 0.5 * w0.sin() * ((a + 1.0 / a) * (1.0 / 1.0 - 1.0) + 2.0).sqrt();
                let k = w0.cos();
                let k2 = 2.0 * a.sqrt() * alpha;
                let (ap, am) = (a + 1.0, a - 1.0);
                norm(a * (ap - am * k + k2), 2.0 * a * (am - ap * k), a * (ap - am * k - k2), ap + am * k + k2, -2.0 * (am + ap * k), ap + am * k - k2)
            } else {
                norm(1.0, 0.0, 0.0, 1.0, 0.0, 0.0)
            }
        }
        // highshelf
        4 => {
            let fr = f.clamp(0.0, 1.0);
            let a = 10.0f64.powf(gain / 40.0);
            if fr == 1.0 {
                norm(1.0, 0.0, 0.0, 1.0, 0.0, 0.0)
            } else if fr > 0.0 {
                let w0 = PI * fr;
                let alpha = 0.5 * w0.sin() * ((a + 1.0 / a) * (1.0 / 1.0 - 1.0) + 2.0).sqrt();
                let k = w0.cos();
                let k2 = 2.0 * a.sqrt() * alpha;
                let (ap, am) = (a + 1.0, a - 1.0);
                norm(a * (ap + am * k + k2), -2.0 * a * (am + ap * k), a * (ap + am * k - k2), ap - am * k + k2, 2.0 * (am - ap * k), ap - am * k - k2)
            } else {
                norm(a * a, 0.0, 0.0, 1.0, 0.0, 0.0)
            }
        }
        // peaking
        5 => {
            let fr = f.clamp(0.0, 1.0);
            let q = q.max(0.0);
            let a = 10.0f64.powf(gain / 40.0);
            if fr > 0.0 && fr < 1.0 {
                if q > 0.0 {
                    let w0 = PI * fr;
                    let alpha = w0.sin() / (2.0 * q);
                    let k = w0.cos();
                    norm(1.0 + alpha * a, -2.0 * k, 1.0 - alpha * a, 1.0 + alpha / a, -2.0 * k, 1.0 - alpha / a)
                } else {
                    norm(a * a, 0.0, 0.0, 1.0, 0.0, 0.0)
                }
            } else {
                norm(1.0, 0.0, 0.0, 1.0, 0.0, 0.0)
            }
        }
        // notch
        6 => {
            let fr = f.clamp(0.0, 1.0);
            let q = q.max(0.0);
            if fr > 0.0 && fr < 1.0 {
                if q > 0.0 {
                    let w0 = PI * fr;
                    let alpha = w0.sin() / (2.0 * q);
                    let k = w0.cos();
                    norm(1.0, -2.0 * k, 1.0, 1.0 + alpha, -2.0 * k, 1.0 - alpha)
                } else {
                    norm(0.0, 0.0, 0.0, 1.0, 0.0, 0.0)
                }
            } else {
                norm(1.0, 0.0, 0.0, 1.0, 0.0, 0.0)
            }
        }
        // allpass
        _ => {
            let fr = f.clamp(0.0, 1.0);
            let q = q.max(0.0);
            if fr > 0.0 && fr < 1.0 {
                if q > 0.0 {
                    let w0 = PI * fr;
                    let alpha = w0.sin() / (2.0 * q);
                    let k = w0.cos();
                    norm(1.0 - alpha, -2.0 * k, 1.0 + alpha, 1.0 + alpha, -2.0 * k, 1.0 - alpha)
                } else {
                    norm(-1.0, 0.0, 0.0, 1.0, 0.0, 0.0)
                }
            } else {
                norm(1.0, 0.0, 0.0, 1.0, 0.0, 0.0)
            }
        }
    }
}

/// How many frames a biquad rings on after its input stops (until its impulse response is
/// under one step of 16 bits), 30 seconds at most, as Chromium reckons it.
fn biquad_tail(c: &[f64; 5], max_frame: f64) -> f64 {
    const AMP: f64 = 1.0 / 32768.0;
    let (b0, b1, b2, a1, a2) = (c[0], c[1], c[2], c[3], c[4]);
    let discrim = a1 * a1 - 4.0 * a2;
    let t = if discrim > 0.0 {
        let r1 = if a1 < 0.0 { (-a1 + discrim.sqrt()) / 2.0 } else { (-a1 - discrim.sqrt()) / 2.0 };
        let r2 = a2 / r1;
        let c1 = (b0 * r1 * r1 + b1 * r1 + b2) / (r2 - r1);
        let c2 = (b0 * r2 * r2 + b1 * r2 + b2) / (r2 - r1);
        (1.0 + (AMP / (c1.abs() + c2.abs())).ln() / r1.abs().ln()).max(0.0)
    } else if discrim < 0.0 {
        let x = -a1 / 2.0;
        let y = (-discrim).sqrt() / 2.0;
        let r = (x * x + y * y).sqrt();
        if r >= 1.0 {
            max_frame
        } else {
            // |b0 r^2 + b1 r + b2| / |r2 - r1| at the root x + iy (and its mirror: the same size)
            let (re, im) = (b0 * (x * x - y * y) + b1 * x + b2, b0 * 2.0 * x * y + b1 * y);
            let c1 = (re * re + im * im).sqrt() / (2.0 * y);
            if c1 == 0.0 {
                0.0
            } else {
                1.0 + (AMP / (2.0 * c1)).ln() / r.ln()
            }
        }
    } else {
        let r = -a1 / 2.0;
        if r == 0.0 {
            2.0
        } else {
            let c1 = (b0 * r * r + b1 * r + b2) / (r * r);
            let c2 = b0 - c1;
            if c1 == 0.0 && c2 == 0.0 {
                0.0
            } else {
                max_frame
            }
        }
    };
    if t.is_finite() {
        t.clamp(0.0, max_frame)
    } else {
        max_frame
    }
}

impl Comp {
    fn new(rate: f64) -> Comp {
        Comp {
            detector_average: 0.0,
            compressor_gain: 1.0,
            metering_gain: 1.0,
            metering_release_k: (1.0 - (-1.0 / (rate * 0.325f32 as f64)).exp()) as f32,
            max_attack_diff_db: -1.0,
            pre: [vec![0.0; 1024], vec![0.0; 1024]],
            pre_r: 0,
            pre_w: 256,
            last_pre_frames: 256,
            db_threshold: -1.0,
            db_knee: -1.0,
            ratio: -1.0,
            slope: -1.0,
            linear_threshold: -1.0,
            knee_threshold: -1.0,
            db_knee_threshold: -1.0,
            db_yknee_threshold: -1.0,
            knee: -1.0,
        }
    }

    fn knee_curve(&self, x: f32, k: f32) -> f32 {
        if x < self.linear_threshold {
            return x;
        }
        self.linear_threshold + (1.0 - (-k * (x - self.linear_threshold)).exp()) / k
    }

    fn saturate(&self, x: f32, k: f32) -> f32 {
        if x < self.knee_threshold {
            self.knee_curve(x, k)
        } else {
            let x_db = lin_to_db(x);
            let y_db = self.db_yknee_threshold + self.slope * (x_db - self.db_knee_threshold);
            db_to_lin(y_db)
        }
    }

    fn slope_at(&self, x: f32, k: f32) -> f32 {
        if x < self.linear_threshold {
            return 1.0;
        }
        let x2 = (x as f64 * 1.001) as f32;
        let (x_db, x2_db) = (lin_to_db(x), lin_to_db(x2));
        let (y_db, y2_db) = (lin_to_db(self.knee_curve(x, k)), lin_to_db(self.knee_curve(x2, k)));
        (y2_db - y_db) / (x2_db - x_db)
    }

    fn k_at_slope(&self, desired: f32) -> f32 {
        let x = db_to_lin(self.db_threshold + self.db_knee);
        let (mut min_k, mut max_k, mut k) = (0.1f32, 10000.0f32, 5.0f32);
        for _ in 0..15 {
            if self.slope_at(x, k) < desired {
                max_k = k;
            } else {
                min_k = k;
            }
            k = (min_k * max_k).sqrt();
        }
        k
    }

    fn curve(&mut self, db_threshold: f32, db_knee: f32, ratio: f32) -> f32 {
        if db_threshold != self.db_threshold || db_knee != self.db_knee || ratio != self.ratio {
            self.db_threshold = db_threshold;
            self.linear_threshold = db_to_lin(db_threshold);
            self.db_knee = db_knee;
            self.ratio = ratio;
            self.slope = 1.0 / ratio;
            let k = self.k_at_slope(1.0 / ratio);
            self.db_knee_threshold = db_threshold + db_knee;
            self.knee_threshold = db_to_lin(self.db_knee_threshold);
            self.db_yknee_threshold = lin_to_db(self.knee_curve(self.knee_threshold, k));
            self.knee = k;
        }
        self.knee
    }

    /// One quantum, both channels (a mono input is the same on both).
    fn process(&mut self, inp: &Buf, out: &mut Buf, p: [f32; 5], rate: f32) {
        let [db_threshold, db_knee, ratio, attack, release] = p;
        let (dry, wet) = (0.0f32, 1.0f32);
        let k = self.curve(db_threshold, db_knee, ratio);
        let full_range_gain = self.saturate(1.0, k);
        let makeup = (1.0 / full_range_gain).powf(0.6);
        let linear_post_gain = db_to_lin(0.0) * makeup;
        let attack_time = attack.max(0.001);
        let attack_frames = attack_time * rate;
        let release_frames = rate * release;
        let sat_release_frames = 0.0025f32 * rate;
        let (y1, y2, y3, y4) = (release_frames * 0.09, release_frames * 0.16, release_frames * 0.42, release_frames * 0.98);
        let a = 0.9999999999999998f32 * y1 + 1.8432219684323923e-16f32 * y2 - 1.9373394351676423e-16f32 * y3 + 8.824516011816245e-18f32 * y4;
        let b = -1.5788320352845888f32 * y1 + 2.3305837032074286f32 * y2 - 0.9141194204840429f32 * y3 + 0.1623677525612032f32 * y4;
        let c = 0.5334142869106424f32 * y1 - 1.272736789213631f32 * y2 + 0.9258856042207512f32 * y3 - 0.18656310191776226f32 * y4;
        let d = 0.08783463138207234f32 * y1 - 0.1694162967925622f32 * y2 + 0.08588057951595272f32 * y3 - 0.00429891410546283f32 * y4;
        let e = -0.042416883008123074f32 * y1 + 0.1115693827987602f32 * y2 - 0.09764676325265872f32 * y3 + 0.028494263462021576f32 * y4;
        // the look-ahead: 6 ms
        let pre_frames = ((0.006f32 * rate) as usize).min(1023);
        if self.last_pre_frames != pre_frames {
            self.last_pre_frames = pre_frames;
            for b in self.pre.iter_mut() {
                for v in b.iter_mut() {
                    *v = 0.0;
                }
            }
            self.pre_r = 0;
            self.pre_w = pre_frames;
        }
        let half_pi = std::f32::consts::FRAC_PI_2;
        let mut frame = 0usize;
        for _ in 0..Q / 32 {
            if !self.detector_average.is_finite() {
                self.detector_average = 1.0;
            }
            let desired_gain = self.detector_average;
            let scaled_desired_gain = desired_gain.asin() / half_pi;
            let is_releasing = scaled_desired_gain > self.compressor_gain;
            let mut diff_db = lin_to_db(self.compressor_gain / scaled_desired_gain);
            let envelope_rate;
            if is_releasing {
                self.max_attack_diff_db = -1.0;
                if !diff_db.is_finite() {
                    diff_db = -1.0;
                }
                let x = 0.25 * (diff_db.clamp(-12.0, 0.0) + 12.0);
                let (x2, x3) = (x * x, x * x * x);
                let x4 = x2 * x2;
                let calc_release_frames = a + b * x + c * x2 + d * x3 + e * x4;
                envelope_rate = db_to_lin(5.0 / calc_release_frames);
            } else {
                if !diff_db.is_finite() {
                    diff_db = 1.0;
                }
                if self.max_attack_diff_db == -1.0 || self.max_attack_diff_db < diff_db {
                    self.max_attack_diff_db = diff_db;
                }
                let eff = self.max_attack_diff_db.max(0.5);
                envelope_rate = 1.0 - (0.25 / eff).powf(1.0 / attack_frames);
            }
            let mut detector_average = self.detector_average;
            let mut compressor_gain = self.compressor_gain;
            for _ in 0..32 {
                let mut compressor_input = 0.0f32;
                for ch in 0..2 {
                    let s = inp.d[if inp.ch > 1 { ch } else { 0 }][frame];
                    self.pre[ch][self.pre_w] = s;
                    if compressor_input < s.abs() {
                        compressor_input = s.abs();
                    }
                }
                let abs_input = compressor_input;
                let shaped = self.saturate(abs_input, k);
                let attenuation = if abs_input <= 0.0001 { 1.0 } else { shaped / abs_input };
                let attenuation_db = (-lin_to_db(attenuation)).max(2.0);
                let db_per_frame = attenuation_db / sat_release_frames;
                let sat_release_rate = db_to_lin(db_per_frame) - 1.0;
                let rate_ = if attenuation > detector_average { sat_release_rate } else { 1.0 };
                detector_average += (attenuation - detector_average) * rate_;
                detector_average = detector_average.min(1.0);
                if !detector_average.is_finite() {
                    detector_average = 1.0;
                }
                if envelope_rate < 1.0 {
                    compressor_gain += (scaled_desired_gain - compressor_gain) * envelope_rate;
                } else {
                    compressor_gain *= envelope_rate;
                    compressor_gain = compressor_gain.min(1.0);
                }
                let post_warp = (half_pi * compressor_gain).sin();
                let total_gain = dry + wet * linear_post_gain * post_warp;
                let db_real_gain = 20.0 * post_warp.log10();
                if db_real_gain < self.metering_gain {
                    self.metering_gain = db_real_gain;
                } else {
                    self.metering_gain += (db_real_gain - self.metering_gain) * self.metering_release_k;
                }
                for ch in 0..2 {
                    out.d[ch][frame] = self.pre[ch][self.pre_r] * total_gain;
                }
                frame += 1;
                self.pre_r = (self.pre_r + 1) & 1023;
                self.pre_w = (self.pre_w + 1) & 1023;
            }
            self.detector_average = detector_average;
            self.compressor_gain = compressor_gain;
        }
        out.ch = 2;
        out.silent = false;
    }
}

impl Kernel {
    /// An impulse response made ready (scaled as a ConvolverNode normalizes it, when asked).
    pub fn build(ir: &Pcm, normalize: bool) -> Kernel {
        let frames = ir.frames();
        let chans = ir.channels().clamp(1, 2);
        let mut scale = 1.0f32;
        if normalize {
            // by its power, to the loudness of the sound without it
            let nch = ir.channels().max(1);
            let mut power = 0.0f32;
            for c in ir.ch.iter() {
                let mut p = 0.0f32;
                for v in c.iter() {
                    p += v * v;
                }
                power += p;
            }
            power = (power / (nch * frames.max(1)) as f32).sqrt();
            if !power.is_finite() || power < 0.000125 {
                power = 0.000125;
            }
            scale = 1.0 / power;
            scale *= 10.0f32.powf(-58.0 * 0.05);
            if ir.rate > 0.0 {
                scale *= 44100.0 / ir.rate as f32;
            }
            if nch == 4 {
                scale *= 0.5;
            }
        }
        let np = ((frames + Q - 1) / Q).max(1);
        let mut parts = Vec::with_capacity(chans);
        for c in 0..chans {
            let src = &ir.ch[c];
            let mut list = Vec::with_capacity(np);
            for p in 0..np {
                let mut re = [0.0f64; 2 * Q];
                let mut im = [0.0f64; 2 * Q];
                for i in 0..Q {
                    if let Some(v) = src.get(p * Q + i) {
                        re[i] = (*v * scale) as f64;
                    }
                }
                fft(&mut re, &mut im, false);
                list.push((0..=Q).map(|i| (re[i] as f32, im[i] as f32)).collect::<Vec<(f32, f32)>>());
            }
            parts.push(list);
        }
        Kernel { parts, frames }
    }
}

impl ConvEng {
    fn new() -> ConvEng {
        ConvEng { x: Vec::new(), pos: 0, prev: [0.0; Q] }
    }

    /// One quantum of `input` convolved with the parts of one response channel.
    fn run(&mut self, parts: &[Vec<(f32, f32)>], input: &[f32; Q], out: &mut [f32; Q]) {
        let np = parts.len();
        if self.x.len() != np {
            self.x = vec![vec![(0.0f32, 0.0f32); Q + 1]; np];
            self.pos = 0;
            self.prev = [0.0; Q];
        }
        // the window: the quantum before and this one
        let mut re = [0.0f64; 2 * Q];
        let mut im = [0.0f64; 2 * Q];
        for i in 0..Q {
            re[i] = self.prev[i] as f64;
            re[Q + i] = input[i] as f64;
        }
        self.prev = *input;
        fft(&mut re, &mut im, false);
        self.pos = (self.pos + 1) % np;
        for i in 0..=Q {
            self.x[self.pos][i] = (re[i] as f32, im[i] as f32);
        }
        // each part with the window as many quanta back
        let mut yr = [0.0f64; Q + 1];
        let mut yi = [0.0f64; Q + 1];
        for (k, h) in parts.iter().enumerate() {
            let x = &self.x[(self.pos + np - k) % np];
            for i in 0..=Q {
                let (hr, hi) = h[i];
                let (xr, xi) = x[i];
                yr[i] += (hr * xr - hi * xi) as f64;
                yi[i] += (hr * xi + hi * xr) as f64;
            }
        }
        for i in 0..=Q {
            re[i] = yr[i];
            im[i] = yi[i];
        }
        for i in 1..Q {
            re[2 * Q - i] = yr[i];
            im[2 * Q - i] = -yi[i];
        }
        fft(&mut re, &mut im, true);
        for i in 0..Q {
            out[i] = (re[Q + i] / (2 * Q) as f64) as f32;
        }
    }
}

impl Node {
    fn new(kind: Kind, n_in: usize, n_out: usize, params: Vec<Param>) -> Node {
        Node {
            kind,
            ins: vec![Vec::new(); n_in],
            to: Vec::new(),
            params,
            n_out,
            ch_count: 2,
            mode: Mode::Max,
            discrete: false,
            sched: Sched { state: Play::Unscheduled, start: 0.0, end: None },
            last_non_silent: 0.0,
            stamp: 0,
            released: false,
            inbuf: vec![Buf::new(); n_in],
            outbuf: vec![Buf::new(); n_out],
        }
    }

    fn is_source(&self) -> bool {
        matches!(self.kind, Kind::Osc(_) | Kind::Const | Kind::BufSrc(_))
    }

    /// How long this node sounds on after its input stops, and how late its output is (seconds).
    fn tail(&self, rate: f64) -> f64 {
        match &self.kind {
            Kind::Biquad(b) => b.tail,
            Kind::Delay(d) => d.max,
            Kind::Comp(_) => 5.0 * 0.325 + 0.006,
            Kind::Conv(c) => c.kernel.as_ref().map(|k| k.frames as f64 / rate).unwrap_or(0.0),
            Kind::Shaper(s) => match &s.curve {
                // a curve that makes sound of silence never rests
                Some(c) if shaper_value(0.0, c) != 0.0 => f64::INFINITY,
                _ => 0.0,
            },
            _ => 0.0,
        }
    }
}

/// A wave shaper's curve at one input: -1 its first point, +1 its last, between points a line.
fn shaper_value(x: f32, c: &[f32]) -> f32 {
    let n = c.len();
    if n == 0 {
        return x;
    }
    let vi = ((x + 1.0) * (0.5 * (n - 1) as f32)).clamp(0.0, (n - 1) as f32);
    let i1 = vi as usize;
    let i2 = (i1 + 1).min(n - 1);
    let f = vi - i1 as f32;
    c[i1] + f * (c[i2] - c[i1])
}

/// The index wrapped into a wave table, four at a time in single precision, as Chromium wraps it.
fn wrap4(x: f32, size: f32, inv: f32) -> f32 {
    let r = x * inv;
    let mut f = r as i32;
    if r < f as f32 {
        f -= 1;
    }
    x - f as f32 * size
}

impl Ctx {
    pub fn new(rate: f64, channels: usize, offline: bool, length: usize) -> Ctx {
        let mut c = Ctx {
            rate,
            frame: 0,
            channels: channels.clamp(1, 2),
            offline,
            length,
            state: State::Running,
            nodes: HashMap::new(),
            outs: HashMap::new(),
            stamp: 0,
            ended: Vec::new(),
            finished: Vec::new(),
            auto: Vec::new(),
            media_in: HashMap::new(),
            quiet: 0,
        };
        let mut dest = Node::new(Kind::Dest, 1, 1, Vec::new());
        dest.mode = Mode::Explicit;
        dest.ch_count = c.channels;
        c.nodes.insert(0, Box::new(dest));
        c
    }

    pub fn time(&self) -> f64 {
        self.frame as f64 / self.rate
    }

    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    /// A new node of one kind ("osc", "gain", "buf", "const", "biquad", "delay", "pan",
    /// "shaper", "comp", "conv", "split", "merge", "analyser", "media", "pass", "mute"); `arg`:
    /// a delay's longest time, a splitter's or merger's channels, a media node's element.
    /// `sine`: the wave a new oscillator starts with.
    pub fn add(&mut self, id: u32, kind: &str, arg: f64, sine: Option<Arc<Wave>>) -> bool {
        if id == 0 || self.nodes.contains_key(&id) || self.nodes.len() >= 100_000 {
            return false;
        }
        let nyq = (self.rate / 2.0) as f32;
        let node = match kind {
            "gain" => Node::new(Kind::Gain, 1, 1, vec![Param::new("gain", 1.0, -FMAX, FMAX, true)]),
            "osc" => {
                let Some(wave) = sine else { return false };
                Node::new(
                    Kind::Osc(Osc { wave, vri: 0.0 }),
                    0,
                    1,
                    vec![Param::new("frequency", 440.0, -nyq, nyq, true), Param::new("detune", 0.0, -153600.0, 153600.0, true)],
                )
            }
            "const" => Node::new(Kind::Const, 0, 1, vec![Param::new("offset", 1.0, -FMAX, FMAX, true)]),
            "buf" => Node::new(
                Kind::BufSrc(BufSrc { buf: None, looping: false, loop_start: 0.0, loop_end: 0.0, pos: 0.0, elapsed: 0.0, begun: false, entered: false, offset: 0.0, dur: None, whole: true }),
                0,
                1,
                vec![Param::new("playbackRate", 1.0, -FMAX, FMAX, false), Param::new("detune", 0.0, -FMAX, FMAX, false)],
            ),
            "biquad" => Node::new(
                Kind::Biquad(Biquad { typ: 0, st: [[0.0; 4]; 2], tail: 0.0 }),
                1,
                1,
                vec![
                    Param::new("frequency", 350.0, 0.0, nyq, true),
                    Param::new("Q", 1.0, -FMAX, FMAX, true),
                    Param::new("gain", 0.0, -FMAX, 1541.273_9, true),
                    Param::new("detune", 0.0, -153600.0, 153600.0, true),
                ],
            ),
            "delay" => {
                let max = if arg > 0.0 && arg < 180.0 { arg } else { 1.0 };
                let len = Q + frame_up(max, self.rate) as usize;
                Node::new(Kind::Delay(Delay { max, buf: [vec![0.0; len], vec![0.0; len]], w: 0 }), 1, 1, vec![Param::new("delayTime", 0.0, 0.0, max as f32, true)])
            }
            "pan" => {
                let mut n = Node::new(Kind::Pan, 1, 1, vec![Param::new("pan", 0.0, -1.0, 1.0, true)]);
                n.mode = Mode::Clamped;
                n
            }
            "shaper" => Node::new(Kind::Shaper(Shaper { curve: None }), 1, 1, Vec::new()),
            "comp" => {
                let mut n = Node::new(
                    Kind::Comp(Box::new(Comp::new(self.rate))),
                    1,
                    1,
                    vec![
                        Param::new("threshold", -24.0, -100.0, 0.0, false),
                        Param::new("knee", 30.0, 0.0, 40.0, false),
                        Param::new("ratio", 12.0, 1.0, 20.0, false),
                        Param::new("attack", 0.003, 0.0, 1.0, false),
                        Param::new("release", 0.25, 0.0, 1.0, false),
                    ],
                );
                n.mode = Mode::Clamped;
                n
            }
            "conv" => {
                let mut n = Node::new(Kind::Conv(Box::new(Conv { kernel: None, eng: [ConvEng::new(), ConvEng::new()] })), 1, 1, Vec::new());
                n.mode = Mode::Clamped;
                n
            }
            "split" => {
                let mut n = Node::new(Kind::Split, 1, (arg as usize).clamp(1, 32), Vec::new());
                n.discrete = true;
                n
            }
            "merge" => {
                let mut n = Node::new(Kind::Merge, (arg as usize).clamp(1, 32), 1, Vec::new());
                n.mode = Mode::Explicit;
                n.ch_count = 1;
                n
            }
            "analyser" => {
                self.auto.push(id);
                Node::new(Kind::Analyser(Box::new(Analyser { ring: vec![0.0; 32768], w: 0, smooth: Vec::new() })), 1, 1, Vec::new())
            }
            "media" => Node::new(Kind::Media(arg as u32), 0, 1, Vec::new()),
            "pass" => Node::new(Kind::Pass, 1, 1, Vec::new()),
            "mute" => Node::new(Kind::Mute, 1, 1, Vec::new()),
            _ => return false,
        };
        self.nodes.insert(id, Box::new(node));
        true
    }

    /// Connect an output of `src` to an input of `dst`, or (`param` named) to one of its parameters.
    pub fn connect(&mut self, src: u32, out: usize, dst: u32, input: usize, param: Option<&str>) -> bool {
        let Some(s) = self.nodes.get(&src) else { return false };
        if out >= s.n_out {
            return false;
        }
        let Some(d) = self.nodes.get_mut(&dst) else { return false };
        let (slot, is_param) = match param {
            Some(name) => {
                let Some(pi) = d.params.iter().position(|p| p.name == name) else { return false };
                if !d.params[pi].ins.contains(&(src, out as u8)) {
                    d.params[pi].ins.push((src, out as u8));
                }
                (pi, 1u8)
            }
            None => {
                if input >= d.ins.len() {
                    return false;
                }
                if !d.ins[input].contains(&(src, out as u8)) {
                    d.ins[input].push((src, out as u8));
                }
                (input, 0u8)
            }
        };
        let link = (dst, slot as u8, out as u8, is_param);
        if let Some(s) = self.nodes.get_mut(&src) {
            if !s.to.contains(&link) {
                s.to.push(link);
            }
        }
        true
    }

    /// Disconnect: every link from `src` that fits what is named (an output, a node, an input
    /// or a parameter of that node; what is not named fits any). `inputs_only`: links to
    /// parameters stay (disconnect(node) leaves what plays into that node's parameters).
    pub fn disconnect(&mut self, src: u32, out: Option<usize>, dst: Option<u32>, input: Option<usize>, param: Option<&str>, inputs_only: bool) {
        let Some(s) = self.nodes.get(&src) else { return };
        let links: Vec<(u32, u8, u8, u8)> = s.to.clone();
        let mut gone: Vec<(u32, u8, u8, u8)> = Vec::new();
        for l in links {
            if out.map(|o| o as u8 != l.2).unwrap_or(false) || dst.map(|d| d != l.0).unwrap_or(false) {
                continue;
            }
            let Some(d) = self.nodes.get_mut(&l.0) else {
                gone.push(l);
                continue;
            };
            if l.3 == 1 {
                if input.is_some() || inputs_only {
                    continue;
                }
                if let Some(name) = param {
                    if d.params.get(l.1 as usize).map(|p| p.name != name).unwrap_or(true) {
                        continue;
                    }
                }
                if let Some(p) = d.params.get_mut(l.1 as usize) {
                    p.ins.retain(|c| *c != (src, l.2));
                }
            } else {
                if param.is_some() || input.map(|i| i as u8 != l.1).unwrap_or(false) {
                    continue;
                }
                if let Some(v) = d.ins.get_mut(l.1 as usize) {
                    v.retain(|c| *c != (src, l.2));
                }
            }
            gone.push(l);
        }
        if let Some(s) = self.nodes.get_mut(&src) {
            s.to.retain(|l| !gone.contains(l));
        }
        self.collect(src);
    }

    /// The node leaves the graph: its links both ways with it.
    fn remove(&mut self, id: u32) {
        if id == 0 {
            return;
        }
        let Some(n) = self.nodes.remove(&id) else { return };
        self.outs.remove(&id);
        self.auto.retain(|a| *a != id);
        for l in n.to.iter() {
            if let Some(d) = self.nodes.get_mut(&l.0) {
                if l.3 == 1 {
                    if let Some(p) = d.params.get_mut(l.1 as usize) {
                        p.ins.retain(|c| c.0 != id);
                    }
                } else if let Some(v) = d.ins.get_mut(l.1 as usize) {
                    v.retain(|c| c.0 != id);
                }
            }
        }
        let mut ups: Vec<u32> = Vec::new();
        for v in n.ins.iter() {
            for c in v.iter() {
                ups.push(c.0);
            }
        }
        for p in n.params.iter() {
            for c in p.ins.iter() {
                ups.push(c.0);
            }
        }
        for u in ups {
            if let Some(s) = self.nodes.get_mut(&u) {
                s.to.retain(|l| l.0 != id);
            }
            self.collect(u);
        }
    }

    /// A node the page has let go of leaves the graph once it can never be heard again:
    /// nothing listens to it, or it is a source that never started.
    fn collect(&mut self, id: u32) {
        let Some(n) = self.nodes.get(&id) else { return };
        if id == 0 || !n.released {
            return;
        }
        let analyser = matches!(n.kind, Kind::Analyser(_));
        if (n.to.is_empty() && !analyser) || (n.is_source() && n.sched.state == Play::Unscheduled) {
            self.remove(id);
        }
    }

    /// The page's script no longer holds this node.
    pub fn release(&mut self, id: u32) {
        if let Some(n) = self.nodes.get_mut(&id) {
            n.released = true;
        }
        self.collect(id);
    }

    /// start(when, offset, duration) of a source. False when it had been started before.
    pub fn start(&mut self, id: u32, when: f64, offset: Option<f64>, dur: Option<f64>) -> bool {
        let now = self.time();
        let Some(n) = self.nodes.get_mut(&id) else { return false };
        if !n.is_source() || n.sched.state != Play::Unscheduled {
            return false;
        }
        n.sched.start = when.max(now);
        n.sched.state = Play::Scheduled;
        // a source at its own speed when it is started (playbackRate 1, detune 0) starts on a
        // whole frame of its buffer; any other from exactly where it was asked to
        let plain = n.params.len() >= 2 && n.params[0].value() == 1.0 && n.params[1].value() == 0.0;
        if let Kind::BufSrc(b) = &mut n.kind {
            b.offset = offset.unwrap_or(0.0).max(0.0);
            b.dur = dur.map(|d| d.max(0.0));
            b.whole = plain;
        }
        true
    }

    pub fn stop(&mut self, id: u32, when: f64) -> bool {
        let Some(n) = self.nodes.get_mut(&id) else { return false };
        if !n.is_source() || n.sched.state == Play::Unscheduled {
            return false;
        }
        n.sched.end = Some(when.max(0.0));
        true
    }

    /// A parameter's automation call (audio.rs, Param::automate).
    pub fn automate(&mut self, id: u32, name: &str, op: &str, a: &[f64], curve: &[f32]) {
        let now = self.time();
        if let Some(p) = self.nodes.get_mut(&id).and_then(|n| n.params.iter_mut().find(|p| p.name == name)) {
            p.automate(op, a, curve, now);
        }
    }

    pub fn param_value(&self, id: u32, name: &str) -> Option<f32> {
        self.nodes.get(&id)?.params.iter().find(|p| p.name == name).map(|p| p.value())
    }

    pub fn set_arate(&mut self, id: u32, name: &str, arate: bool) {
        if let Some(p) = self.nodes.get_mut(&id).and_then(|n| n.params.iter_mut().find(|p| p.name == name)) {
            p.arate = arate;
        }
    }

    /// An oscillator's wave (one of the four shapes, or a page's own).
    pub fn set_wave(&mut self, id: u32, wave: Arc<Wave>) {
        if let Some(Kind::Osc(o)) = self.nodes.get_mut(&id).map(|n| &mut n.kind) {
            o.wave = wave;
        }
    }

    /// A buffer source's sound (once), or a convolver's response (`kernel`).
    pub fn set_buffer(&mut self, id: u32, pcm: Option<Arc<Pcm>>) {
        let Some(n) = self.nodes.get_mut(&id) else { return };
        let plain = n.params.len() >= 2 && n.params[0].value() == 1.0 && n.params[1].value() == 0.0;
        if let Kind::BufSrc(b) = &mut n.kind {
            b.buf = pcm;
            if !b.begun {
                b.whole = plain;
            }
        }
    }

    pub fn set_kernel(&mut self, id: u32, kernel: Option<Arc<Kernel>>) {
        if let Some(Kind::Conv(c)) = self.nodes.get_mut(&id).map(|n| &mut n.kind) {
            c.kernel = kernel;
            c.eng = [ConvEng::new(), ConvEng::new()];
        }
    }

    pub fn set_curve(&mut self, id: u32, curve: Option<Vec<f32>>) {
        if let Some(Kind::Shaper(s)) = self.nodes.get_mut(&id).map(|n| &mut n.kind) {
            s.curve = curve.map(Arc::new);
        }
    }

    /// A named setting of a node: "type" (a biquad's, by number), "loop", "loopStart",
    /// "loopEnd", "channelCount", "channelCountMode" (0 max, 1 clamped-max, 2 explicit),
    /// "channelInterpretation" (1 discrete).
    pub fn set_num(&mut self, id: u32, attr: &str, v: f64) {
        let Some(n) = self.nodes.get_mut(&id) else { return };
        match (attr, &mut n.kind) {
            ("type", Kind::Biquad(b)) => b.typ = (v as u8).min(7),
            ("loop", Kind::BufSrc(b)) => b.looping = v != 0.0,
            ("loopStart", Kind::BufSrc(b)) => b.loop_start = v,
            ("loopEnd", Kind::BufSrc(b)) => b.loop_end = v,
            ("channelCount", k) => {
                if !matches!(k, Kind::Dest | Kind::Merge) {
                    n.ch_count = (v as usize).clamp(1, 2);
                }
            }
            ("channelCountMode", k) => {
                if !matches!(k, Kind::Dest | Kind::Merge) {
                    n.mode = match v as i32 {
                        1 => Mode::Clamped,
                        2 => Mode::Explicit,
                        _ => Mode::Max,
                    };
                }
            }
            ("channelInterpretation", _) => n.discrete = v != 0.0,
            _ => {}
        }
    }

    /// A biquad's response at each of `freqs` (Hz), with its parameters as they stand:
    /// (magnitudes, phases); a frequency outside 0 to half the sample rate answers NaN.
    pub fn biquad_response(&self, id: u32, freqs: &[f32]) -> (Vec<f32>, Vec<f32>) {
        let mut mag = vec![1.0f32; freqs.len()];
        let mut phase = vec![0.0f32; freqs.len()];
        let Some(n) = self.nodes.get(&id) else { return (mag, phase) };
        let Kind::Biquad(bq) = &n.kind else { return (mag, phase) };
        let nyq = self.rate / 2.0;
        let v: Vec<f64> = n.params.iter().map(|p| p.value() as f64).collect();
        let mut f = v[0] / nyq;
        if v[3] != 0.0 {
            f *= (v[3] / 1200.0).exp2();
        }
        let c = biquad_coef(bq.typ, f, v[1], v[2]);
        for (i, fr) in freqs.iter().enumerate() {
            let w = *fr as f64 / nyq;
            if !(0.0..=1.0).contains(&w) {
                mag[i] = f32::NAN;
                phase[i] = f32::NAN;
                continue;
            }
            // H = (b0 + (b1 + b2 z) z) / (1 + (a1 + a2 z) z), z = e^(-i pi w)
            let omega = -PI * w;
            let (zr, zi) = (omega.cos(), omega.sin());
            let (pr, pi) = (c[1] + c[2] * zr, c[2] * zi);
            let (nr, ni) = (c[0] + pr * zr - pi * zi, pr * zi + pi * zr);
            let (qr, qi) = (c[3] + c[4] * zr, c[4] * zi);
            let (dr, di) = (1.0 + qr * zr - qi * zi, qr * zi + qi * zr);
            let den = dr * dr + di * di;
            let (hr, hi) = ((nr * dr + ni * di) / den, (ni * dr - nr * di) / den);
            mag[i] = (hr * hr + hi * hi).sqrt() as f32;
            phase[i] = hi.atan2(hr) as f32;
        }
        (mag, phase)
    }

    /// A compressor's reduction now, in decibels.
    pub fn reduction(&self, id: u32) -> f32 {
        match self.nodes.get(&id).map(|n| &n.kind) {
            Some(Kind::Comp(c)) => c.metering_gain,
            _ => 0.0,
        }
    }

    /// An analyser's last `n` samples (the newest last).
    pub fn analyser_time(&self, id: u32, n: usize) -> Vec<f32> {
        let mut out = vec![0.0f32; n];
        if let Some(Kind::Analyser(a)) = self.nodes.get(&id).map(|n| &n.kind) {
            let len = a.ring.len();
            for (i, o) in out.iter_mut().enumerate() {
                *o = a.ring[(a.w + len - n.min(len) + i) % len];
            }
        }
        out
    }

    /// An analyser's spectrum over its last `n` samples (a power of two), smoothed over time by
    /// `smoothing`: n/2 magnitudes, as Chromium's AnalyserNode computes them.
    pub fn analyser_freq(&mut self, id: u32, n: usize, smoothing: f64) -> Vec<f32> {
        let n = n.clamp(32, 32768).next_power_of_two();
        let t = self.analyser_time(id, n);
        let Some(Kind::Analyser(a)) = self.nodes.get_mut(&id).map(|n| &mut n.kind) else { return vec![0.0; n / 2] };
        let mut re = vec![0.0f64; n];
        let mut im = vec![0.0f64; n];
        for i in 0..n {
            let x = i as f64 / n as f64;
            let w = 0.42 - 0.5 * (2.0 * PI * x).cos() + 0.08 * (4.0 * PI * x).cos();
            re[i] = t[i] as f64 * w;
        }
        fft(&mut re, &mut im, false);
        if a.smooth.len() != n / 2 {
            a.smooth = vec![0.0; n / 2];
        }
        let k = smoothing.clamp(0.0, 1.0);
        for i in 0..n / 2 {
            let mag = (re[i] * re[i] + im[i] * im[i]).sqrt() / n as f64;
            a.smooth[i] = (k * a.smooth[i] as f64 + (1.0 - k) * mag) as f32;
        }
        a.smooth.clone()
    }

    // ------------------------------------------------------------------ rendering

    /// The next 128 frames: what reaches the destination.
    pub fn render_quantum(&mut self) -> Buf {
        if self.state != State::Running {
            return Buf::new();
        }
        self.stamp += 1;
        self.pull(0);
        for k in 0..self.auto.len() {
            let id = self.auto[k];
            self.pull(id);
        }
        let mut out = Buf::new();
        out.ch = self.channels;
        if let Some(b) = self.outs.get(&0).and_then(|v| v.first()) {
            out = *b;
        }
        // sources that ended leave the graph; the page hears of each
        if !self.finished.is_empty() {
            let done = std::mem::take(&mut self.finished);
            for id in done {
                self.ended.push(id);
                self.remove(id);
            }
        }
        self.frame += Q as u64;
        self.quiet = if out.silent { self.quiet + Q as u64 } else { 0 };
        // now and then: nodes the page let go of whose sound has run out
        if self.stamp % 256 == 0 {
            let idle: Vec<u32> = self
                .nodes
                .iter()
                .filter(|(id, n)| **id != 0 && n.released && !n.is_source() && n.ins.iter().all(|v| v.is_empty()) && self.outs.get(*id).map(|o| o.iter().all(|b| b.silent)).unwrap_or(true))
                .map(|(id, _)| *id)
                .collect();
            for id in idle {
                self.remove(id);
            }
        }
        out
    }

    /// Whether anything in the graph may still sound of itself: a source scheduled or playing.
    pub fn busy(&self) -> bool {
        self.nodes.values().any(|n| (n.is_source() && matches!(n.sched.state, Play::Scheduled | Play::Playing)) || matches!(n.kind, Kind::Media(_)))
    }

    fn pull(&mut self, id: u32) {
        // a node being rendered is out of the map: a loop back to it hears its last quantum
        let Some(mut node) = self.nodes.remove(&id) else { return };
        if node.stamp == self.stamp {
            self.nodes.insert(id, node);
            return;
        }
        node.stamp = self.stamp;
        for i in 0..node.ins.len() {
            let mut maxch = 1usize;
            for k in 0..node.ins[i].len() {
                let (s, o) = node.ins[i][k];
                self.pull(s);
                if let Some(b) = self.outs.get(&s).and_then(|v| v.get(o as usize)) {
                    maxch = maxch.max(b.ch);
                }
            }
            let ch = match node.mode {
                Mode::Max => maxch,
                Mode::Clamped => maxch.min(node.ch_count),
                Mode::Explicit => node.ch_count,
            };
            let mut b = Buf::new();
            b.ch = ch.clamp(1, 2);
            for k in 0..node.ins[i].len() {
                let (s, o) = node.ins[i][k];
                if let Some(sb) = self.outs.get(&s).and_then(|v| v.get(o as usize)) {
                    b.sum(sb, node.discrete);
                }
            }
            node.inbuf[i] = b;
        }
        let now = self.time();
        let silent_inputs = node.inbuf.iter().all(|b| b.silent);
        let rests = if node.is_source() {
            matches!(node.sched.state, Play::Unscheduled | Play::Finished) || matches!(&node.kind, Kind::BufSrc(b) if b.buf.is_none())
        } else {
            node.last_non_silent + node.tail(self.rate) < now
        };
        if silent_inputs && rests && !matches!(node.kind, Kind::Dest | Kind::Media(_) | Kind::Analyser(_)) {
            self.rest(&mut node);
        } else {
            self.process(id, &mut node);
        }
        if !silent_inputs {
            node.last_non_silent = (self.frame + Q as u64) as f64 / self.rate;
        }
        match self.outs.get_mut(&id) {
            Some(v) if v.len() == node.outbuf.len() => v.copy_from_slice(&node.outbuf),
            _ => {
                self.outs.insert(id, node.outbuf.clone());
            }
        }
        self.nodes.insert(id, node);
    }

    /// What is connected to a parameter, summed to one channel (its sources rendered first).
    fn conn(&mut self, p: &Param) -> Option<[f32; Q]> {
        if p.ins.is_empty() {
            return None;
        }
        let mut sum = [0.0f32; Q];
        for k in 0..p.ins.len() {
            let (s, o) = p.ins[k];
            self.pull(s);
            if let Some(b) = self.outs.get(&s).and_then(|v| v.get(o as usize)) {
                if !b.silent {
                    let m = b.mono();
                    for i in 0..Q {
                        sum[i] += m[i];
                    }
                }
            }
        }
        Some(sum)
    }

    /// Whether a parameter changes within this quantum (automation under way, or something
    /// connected to it).
    fn moving(&self, p: &Param) -> bool {
        p.has_values(self.frame, self.rate) || !p.ins.is_empty()
    }

    fn pvalues(&mut self, p: &mut Param, out: &mut [f32; Q]) {
        let c = self.conn(p);
        p.values(self.frame, self.rate, c.as_ref(), out);
    }

    fn pfinal(&mut self, p: &mut Param) -> f32 {
        let c = self.conn(p);
        p.final_value(self.frame, self.rate, c.as_ref())
    }

    /// A node with nothing coming in and nothing left to say: silence out; its parameters'
    /// timelines still move on.
    fn rest(&mut self, node: &mut Node) {
        let in_ch = node.inbuf.first().map(|b| b.ch).unwrap_or(1);
        let ch = match node.kind {
            Kind::Pan | Kind::Comp(_) => 2,
            Kind::Osc(_) | Kind::Const | Kind::Split => 1,
            Kind::BufSrc(ref b) => b.buf.as_ref().map(|p| p.channels().clamp(1, 2)).unwrap_or(1),
            Kind::Merge => node.ins.len().clamp(1, 2),
            _ => in_ch,
        };
        for o in node.outbuf.iter_mut() {
            o.zero(ch);
        }
        if !matches!(node.kind, Kind::BufSrc(_)) {
            let mut scratch = [0.0f32; Q];
            for i in 0..node.params.len() {
                self.pvalues(&mut node.params[i], &mut scratch);
            }
        }
    }

    /// Where in this quantum a source plays: (the first frame, how many frames, how far its
    /// true start lies from its first frame). A source that ends is marked finished.
    fn schedule(&mut self, id: u32, s: &mut Sched) -> (usize, usize, f64) {
        let (qs, qe) = (self.frame, self.frame + Q as u64);
        let start_frame = frame_up(s.start, self.rate);
        let end_frame = s.end.map(|e| frame_up(e, self.rate)).unwrap_or(0);
        if s.end.is_some() && end_frame <= qs && s.state != Play::Finished {
            s.state = Play::Finished;
            self.finished.push(id);
        }
        if matches!(s.state, Play::Unscheduled | Play::Finished) || start_frame >= qe {
            return (0, 0, 0.0);
        }
        let mut sfo = 0.0;
        if s.state == Play::Scheduled {
            s.state = Play::Playing;
            sfo = s.start * self.rate - start_frame as f64;
        }
        let qoff = (if start_frame > qs { (start_frame - qs) as usize } else { 0 }).min(Q);
        let mut n = Q - qoff;
        if n == 0 {
            return (qoff, 0, sfo);
        }
        if s.end.is_some() && end_frame >= qs && end_frame < qe {
            let zero_start = (end_frame - qs) as usize;
            let to_zero = Q - zero_start;
            n = n.saturating_sub(to_zero);
            s.state = Play::Finished;
            self.finished.push(id);
        }
        (qoff, n, sfo)
    }

    fn process(&mut self, id: u32, node: &mut Node) {
        let rate = self.rate;
        let Node { kind, params, sched, inbuf, outbuf, ins, .. } = node;
        match kind {
            Kind::Dest | Kind::Pass => {
                outbuf[0] = inbuf[0];
            }
            Kind::Mute => outbuf[0].zero(1),
            Kind::Media(m) => {
                outbuf[0] = self.media_in.get(m).copied().unwrap_or(Buf::new());
            }
            Kind::Analyser(a) => {
                outbuf[0] = inbuf[0];
                let m = inbuf[0].mono();
                let len = a.ring.len();
                for v in m.iter() {
                    a.ring[a.w] = *v;
                    a.w = (a.w + 1) % len;
                }
            }
            Kind::Gain => {
                let inp = &inbuf[0];
                let out = &mut outbuf[0];
                if self.moving(&params[0]) && params[0].arate {
                    let mut g = [0.0f32; Q];
                    self.pvalues(&mut params[0], &mut g);
                    out.zero(inp.ch);
                    if !inp.silent {
                        for c in 0..inp.ch {
                            for i in 0..Q {
                                out.d[c][i] = inp.d[c][i] * g[i];
                            }
                        }
                        out.silent = false;
                    }
                } else {
                    let g = if self.moving(&params[0]) { self.pfinal(&mut params[0]) } else { params[0].value() };
                    out.zero(inp.ch);
                    if g != 0.0 && !inp.silent {
                        for c in 0..inp.ch {
                            for i in 0..Q {
                                out.d[c][i] = inp.d[c][i] * g;
                            }
                        }
                        out.silent = false;
                    }
                }
            }
            Kind::Const => {
                let out = &mut outbuf[0];
                out.zero(1);
                let (qoff, n, _) = self.schedule(id, sched);
                if n == 0 {
                    return;
                }
                if self.moving(&params[0]) && params[0].arate {
                    let mut v = [0.0f32; Q];
                    self.pvalues(&mut params[0], &mut v);
                    out.d[0][qoff..qoff + n].copy_from_slice(&v[qoff..qoff + n]);
                    out.silent = false;
                } else {
                    let v = if self.moving(&params[0]) { self.pfinal(&mut params[0]) } else { params[0].value() };
                    if v != 0.0 {
                        for o in out.d[0][qoff..qoff + n].iter_mut() {
                            *o = v;
                        }
                        out.silent = false;
                    }
                }
            }
            Kind::Osc(o) => {
                let out = &mut outbuf[0];
                out.zero(1);
                let (qoff, nframes, sfo) = self.schedule(id, sched);
                if nframes == 0 {
                    return;
                }
                let wave = o.wave.clone();
                let size = wave.size;
                let inv_size = 1.0 / size as f64;
                let mask = size - 1;
                let rate_scale = wave.rate_scale;
                let nyq = (rate / 2.0) as f32;
                // the phase steps: frame by frame when the frequency or the detune moves
                let mut incs = [0.0f32; Q];
                let mut has_sa = false;
                let mut has_freq = false;
                let mut final_scale = rate_scale;
                let mut freq_final = 0.0f32;
                let mut det_final = 0.0f32;
                let (pf, pd) = params.split_at_mut(1);
                if self.moving(&pf[0]) && pf[0].arate {
                    has_sa = true;
                    has_freq = true;
                    self.pvalues(&mut pf[0], &mut incs);
                } else {
                    freq_final = self.pfinal(&mut pf[0]);
                    final_scale *= freq_final;
                }
                if self.moving(&pd[0]) && pd[0].arate {
                    has_sa = true;
                    let mut det = [0.0f32; Q];
                    self.pvalues(&mut pd[0], &mut det);
                    let k = (1.0f64 / 1200.0) as f32;
                    for v in det.iter_mut() {
                        *v = 2.0f32.powf(*v * k);
                    }
                    if has_freq {
                        for i in 0..Q {
                            incs[i] *= det[i];
                        }
                    } else {
                        incs = det;
                    }
                } else {
                    det_final = self.pfinal(&mut pd[0]);
                    final_scale *= (det_final / 1200.0).exp2();
                }
                if has_sa {
                    for v in incs.iter_mut() {
                        *v = v.clamp(-nyq, nyq) * final_scale;
                    }
                }
                let mut frequency = 0.0f32;
                if !has_sa {
                    frequency = (freq_final * (det_final / 1200.0).exp2()).clamp(-nyq, nyq);
                }
                let mut vri = o.vri;
                let mut at = qoff;
                let mut n = nframes;
                if sfo > 0.0 {
                    at += 1;
                    n = n.saturating_sub(1);
                    vri += (1.0 - sfo) * frequency as f64 * rate_scale as f64;
                } else if sfo < 0.0 {
                    vri = -sfo * frequency as f64 * rate_scale as f64;
                }
                let dest = &mut out.d[0];
                if has_sa {
                    // frame by frame: four at a time when all four step fast enough for a line
                    // between samples (their sums kept in double precision), else one at a time
                    let inv_rate_scale = 1.0 / rate_scale;
                    let mut k = 0usize;
                    while k + 4 <= n {
                        let ph = [incs[k], incs[k + 1], incs[k + 2], incs[k + 3]];
                        let big = ph.iter().all(|p| p.abs() >= 0.3);
                        if big {
                            let mut sum = [0.0f64; 4];
                            sum[0] = ph[0] as f64;
                            for m in 1..4 {
                                sum[m] = sum[m - 1] + ph[m] as f64;
                            }
                            for m in 0..4 {
                                let mut idx = vri + if m == 0 { 0.0 } else { sum[m - 1] };
                                idx -= (idx * inv_size).floor() * size as f64;
                                let (hi, lo, tf) = wave.pick(inv_rate_scale * ph[m], true);
                                let r0 = (idx as usize) & mask;
                                let r1 = (r0 + 1) & mask;
                                let f = (idx - (idx as i64) as f64) as f32;
                                let sh = hi[r0] + f * (hi[r1] - hi[r0]);
                                let sl = lo[r0] + f * (lo[r1] - lo[r0]);
                                dest[at + k + m] = sh + tf * (sl - sh);
                            }
                            vri += sum[3];
                            vri -= (vri * inv_size).floor() * size as f64;
                        } else {
                            for m in 0..4 {
                                let (hi, lo, tf) = wave.pick(inv_rate_scale * ph[m], true);
                                dest[at + k + m] = wave_read(vri, ph[m].abs(), mask, tf, hi, lo);
                                vri += ph[m] as f64;
                                vri -= (vri * inv_size).floor() * size as f64;
                            }
                        }
                        k += 4;
                    }
                    while k < n {
                        let incr = incs[k];
                        let (hi, lo, tf) = wave.pick(inv_rate_scale * incr, false);
                        dest[at + k] = wave_read(vri, incr.abs(), mask, tf, hi, lo);
                        vri += incr as f64;
                        vri -= (vri * inv_size).floor() * size as f64;
                        k += 1;
                    }
                } else {
                    let incr = frequency * rate_scale;
                    let (hi, lo, tf) = wave.pick(frequency, false);
                    if incr >= 0.3 {
                        // one step for the whole quantum: four at a time, the index kept in
                        // single precision within the quantum, as Chromium keeps it
                        let (fsize, finv) = (size as f32, 1.0f32 / size as f32);
                        let mut lane = [vri as f32, (vri + incr as f64) as f32, (vri + (2.0 * incr) as f64) as f32, (vri + (3.0 * incr) as f64) as f32];
                        for l in lane.iter_mut() {
                            *l = wrap4(*l, fsize, finv);
                        }
                        let step = 4.0 * incr;
                        let mut k = 0usize;
                        while k + 4 <= n {
                            for (m, l) in lane.iter_mut().enumerate() {
                                let r0 = ((*l as i32) as usize) & mask;
                                let r1 = (r0 + 1) & mask;
                                let f = *l - (*l as i32) as f32;
                                let sh = hi[r0] + f * (hi[r1] - hi[r0]);
                                let sl = lo[r0] + f * (lo[r1] - lo[r0]);
                                dest[at + k + m] = sh + tf * (sl - sh);
                                *l = wrap4(*l + step, fsize, finv);
                            }
                            k += 4;
                        }
                        let mut v = vri + (k as f32 * incr) as f64;
                        v -= (v * inv_size).floor() * size as f64;
                        while k < n {
                            let r0 = (v as usize) & mask;
                            let r1 = (r0 + 1) & mask;
                            let f = v as f32 - r0 as f32;
                            let sh = (1.0 - f) * hi[r0] + f * hi[r1];
                            let sl = (1.0 - f) * lo[r0] + f * lo[r1];
                            dest[at + k] = (1.0 - tf) * sh + tf * sl;
                            v += incr as f64;
                            v -= (v * inv_size).floor() * size as f64;
                            k += 1;
                        }
                        vri += (n as f32 * incr) as f64;
                        vri -= (vri * inv_size).floor() * size as f64;
                    } else {
                        for k in 0..n {
                            dest[at + k] = wave_read(vri, incr.abs(), mask, tf, hi, lo);
                            vri += incr as f64;
                            vri -= (vri * inv_size).floor() * size as f64;
                        }
                    }
                }
                o.vri = vri;
                out.silent = false;
            }
            Kind::BufSrc(b) => {
                // As Chromium plays a buffer: a place in it that moves by the playback rate each
                // frame (backwards when the rate is below zero), read between two samples in a
                // line; a loop wraps it; a duration counts what has been played.
                let out = &mut outbuf[0];
                let Some(pcm) = b.buf.clone() else {
                    out.zero(1);
                    return;
                };
                let chans = pcm.channels().clamp(1, 2);
                out.zero(chans);
                let (qoff, nframes, sto) = self.schedule(id, sched);
                if nframes == 0 {
                    return;
                }
                let len = pcm.frames();
                if len == 0 {
                    return;
                }
                let brate = pcm.rate;
                // the rate for this quantum: the buffer's own against the context's, the
                // playback rate and the detune
                let (pr, pd) = params.split_at_mut(1);
                let base = self.pfinal(&mut pr[0]) as f64;
                let det = self.pfinal(&mut pd[0]);
                let mut prate = brate / rate * base;
                prate *= (2.0f64).powf((det / 1200.0) as f64);
                prate = if prate.is_nan() { 1.0 } else { prate.clamp(-1024.0, 1024.0) };
                let (mut ls, mut le) = (0.0f64, len as f64);
                if b.looping {
                    if b.loop_start >= 0.0 && b.loop_end > 0.0 && b.loop_start < b.loop_end {
                        ls = b.loop_start * brate;
                        le = (b.loop_end * brate).min(len as f64);
                    }
                } else {
                    b.entered = false;
                }
                let delta = le - ls;
                let secs = pcm.seconds();
                let off = b.offset.clamp(0.0, secs);
                let mut first = if b.whole { (off * brate).round() } else { off * brate };
                if b.looping && prate >= 0.0 && first >= le {
                    // started past the loop's end: it begins at the loop's start
                    first = ls;
                }
                if b.looping && prate < 0.0 && first < ls {
                    first = ls;
                }
                let limit = b.dur.map(|d| d * brate).unwrap_or(f64::INFINITY);
                if !b.begun {
                    b.begun = true;
                    b.pos = first;
                    b.elapsed = 0.0;
                    // a start between two frames: the place has already moved on by that much
                    if sto < 0.0 {
                        b.pos += -sto * prate;
                    }
                }
                let mut done = false;
                for wi in qoff..qoff + nframes {
                    if b.elapsed >= limit {
                        done = true;
                        break;
                    }
                    if b.looping && delta > 0.0 {
                        if !b.entered && ((first < le && b.pos >= ls) || (first >= le && b.pos < le)) {
                            b.entered = true;
                        }
                        if b.entered {
                            while b.pos >= le {
                                b.pos -= delta;
                            }
                            while b.pos < ls {
                                b.pos += delta;
                            }
                        }
                    }
                    if b.pos < 0.0 || b.pos >= len as f64 {
                        // off the end going forwards, or off the start going backwards: a source
                        // that is not looping is done (before the start going forwards, or past
                        // the end going backwards, it is only silent for now)
                        let gone = if prate >= 0.0 { b.pos >= len as f64 } else { b.pos < 0.0 };
                        if gone && (!b.looping || delta <= 0.0) {
                            done = true;
                            break;
                        }
                    } else {
                        let ri = b.pos as usize;
                        let f = b.pos - ri as f64;
                        let mut r2 = ri + 1;
                        let mut on_line = false;
                        if b.looping && (ri as f64) < le && (r2 as f64) >= le {
                            // the sample after the loop's last is the loop's first
                            r2 = ((b.pos + 1.0 - delta).max(0.0) as usize).min(len - 1);
                        } else if r2 >= len {
                            if b.looping {
                                r2 = ((b.pos + 1.0 - delta).max(0.0) as usize).min(len - 1);
                            } else {
                                r2 = ri;
                                on_line = ri >= 1;
                            }
                        }
                        for c in 0..chans {
                            let src = &pcm.ch[c];
                            let v = if on_line {
                                // the last sample: on along the line of the last two
                                let (s1, s2) = (src[ri - 1] as f64, src[ri] as f64);
                                s2 + (s2 - s1) * f
                            } else {
                                let (s1, s2) = (src[ri] as f64, src[r2] as f64);
                                (1.0 - f) * s1 + f * s2
                            };
                            out.d[c][wi] = v as f32;
                        }
                    }
                    b.pos += prate;
                    b.elapsed += prate.abs();
                }
                out.silent = false;
                if done && sched.state != Play::Finished {
                    sched.state = Play::Finished;
                    self.finished.push(id);
                }
            }
            Kind::Biquad(bq) => {
                let inp = inbuf[0];
                let out = &mut outbuf[0];
                let nyq = rate / 2.0;
                let moving = params.iter().any(|p| self.moving(p));
                let arate = params.iter().any(|p| p.arate);
                let mut coefs: Vec<[f64; 5]> = Vec::new();
                if moving && arate {
                    let mut v = [[0.0f32; Q]; 4];
                    for (i, p) in params.iter_mut().enumerate() {
                        self.pvalues(p, &mut v[i]);
                    }
                    let constant = v.iter().all(|a| a.iter().all(|x| *x == a[0]));
                    let count = if constant { 1 } else { Q };
                    for k in 0..count {
                        let mut f = v[0][k] as f64 / nyq;
                        if v[3][k] != 0.0 {
                            f *= ((v[3][k] / 1200.0) as f64).exp2();
                        }
                        coefs.push(biquad_coef(bq.typ, f, v[1][k] as f64, v[2][k] as f64));
                    }
                } else {
                    let mut v = [0.0f32; 4];
                    for (i, p) in params.iter_mut().enumerate() {
                        v[i] = self.pfinal(p);
                    }
                    let mut f = v[0] as f64 / nyq;
                    if v[3] != 0.0 {
                        f *= ((v[3] / 1200.0) as f64).exp2();
                    }
                    coefs.push(biquad_coef(bq.typ, f, v[1] as f64, v[2] as f64));
                }
                bq.tail = biquad_tail(&coefs[coefs.len() - 1], 30.0 * rate) / rate;
                out.zero(inp.ch);
                for c in 0..inp.ch {
                    let [mut x1, mut x2, mut y1, mut y2] = bq.st[c];
                    for i in 0..Q {
                        let k = if coefs.len() > 1 { &coefs[i] } else { &coefs[0] };
                        let x = inp.d[c][i];
                        let y = (k[0] * x as f64 + k[1] * x1 + k[2] * x2 - k[3] * y1 - k[4] * y2) as f32;
                        out.d[c][i] = y;
                        x2 = x1;
                        x1 = x as f64;
                        y2 = y1;
                        y1 = y as f64;
                    }
                    // (numbers too small to hear are let go, so they never slow the filter)
                    let tiny = |v: f64| if v.abs() < 1e-30 { 0.0 } else { v };
                    bq.st[c] = [tiny(x1), tiny(x2), tiny(y1), tiny(y2)];
                }
                out.silent = false;
            }
            Kind::Delay(d) => {
                let inp = inbuf[0];
                let out = &mut outbuf[0];
                let len = d.buf[0].len();
                out.zero(inp.ch);
                let max = d.max;
                if self.moving(&params[0]) && params[0].arate {
                    let mut times = [0.0f32; Q];
                    self.pvalues(&mut params[0], &mut times);
                    for t in times.iter_mut() {
                        *t = if t.is_nan() { 0.0 } else { t.clamp(0.0, max as f32) };
                    }
                    for c in 0..inp.ch {
                        let buf = &mut d.buf[c];
                        for i in 0..Q {
                            buf[(d.w + i) % len] = inp.d[c][i];
                        }
                        // where to read, in single precision, as Chromium's four-at-a-time path has it
                        let (flen, frate) = (len as f32, rate as f32);
                        for i in 0..Q {
                            let w = ((d.w + i) % len) as f32;
                            let mut pos = (w + flen) - times[i] * frate;
                            if pos >= flen {
                                pos -= flen;
                            }
                            let i1 = (pos as usize).min(len - 1);
                            let i2 = (i1 + 1) % len;
                            let f = pos - i1 as f32;
                            out.d[c][i] = buf[i1] + f * (buf[i2] - buf[i1]);
                        }
                    }
                } else {
                    let t = self.pfinal(&mut params[0]);
                    let t = if t.is_nan() { 0.0 } else { t.clamp(0.0, max as f32) };
                    // one delay for the quantum; where to read is worked out in single
                    // precision here too, as Chromium has it
                    let (flen, frames) = (len as f32, t * rate as f32);
                    for c in 0..inp.ch {
                        let buf = &mut d.buf[c];
                        let mut pos = (d.w as f32 + flen) - frames;
                        if pos >= flen {
                            pos -= flen;
                        }
                        let i1 = (pos as usize).min(len - 1);
                        let f = pos - i1 as f32;
                        for i in 0..Q {
                            buf[(d.w + i) % len] = inp.d[c][i];
                        }
                        for i in 0..Q {
                            let s1 = buf[(i1 + i) % len];
                            out.d[c][i] = if f != 0.0 {
                                let s2 = buf[(i1 + 1 + i) % len];
                                s1 + f * (s2 - s1)
                            } else {
                                s1
                            };
                        }
                    }
                }
                // a channel not coming in rings out with silence
                for c in inp.ch..2 {
                    let buf = &mut d.buf[c];
                    for i in 0..Q {
                        buf[(d.w + i) % len] = 0.0;
                    }
                }
                d.w = (d.w + Q) % len;
                out.silent = false;
            }
            Kind::Pan => {
                let inp = inbuf[0];
                let out = &mut outbuf[0];
                out.zero(2);
                if node_unconnected(ins) {
                    return;
                }
                let mut pan = [0.0f32; Q];
                if self.moving(&params[0]) && params[0].arate {
                    self.pvalues(&mut params[0], &mut pan);
                } else {
                    let v = if self.moving(&params[0]) { self.pfinal(&mut params[0]) } else { params[0].value() };
                    pan = [v; Q];
                }
                let half_pi = PI / 2.0;
                for i in 0..Q {
                    let p = (pan[i] as f64).clamp(-1.0, 1.0);
                    if inp.ch == 1 {
                        let r = (p * 0.5 + 0.5) * half_pi;
                        let x = inp.d[0][i] as f64;
                        out.d[0][i] = (x * r.cos()) as f32;
                        out.d[1][i] = (x * r.sin()) as f32;
                    } else {
                        let r = (if p <= 0.0 { p + 1.0 } else { p }) * half_pi;
                        let (gl, gr) = (r.cos(), r.sin());
                        let (l, rr) = (inp.d[0][i] as f64, inp.d[1][i] as f64);
                        if p <= 0.0 {
                            out.d[0][i] = (l + rr * gl) as f32;
                            out.d[1][i] = (rr * gr) as f32;
                        } else {
                            out.d[0][i] = (l * gl) as f32;
                            out.d[1][i] = (rr + l * gr) as f32;
                        }
                    }
                }
                out.silent = false;
            }
            Kind::Shaper(s) => {
                let inp = inbuf[0];
                let out = &mut outbuf[0];
                match &s.curve {
                    None => *out = inp,
                    Some(c) => {
                        out.zero(inp.ch);
                        for ch in 0..inp.ch {
                            for i in 0..Q {
                                out.d[ch][i] = shaper_value(inp.d[ch][i], c);
                            }
                        }
                        out.silent = false;
                    }
                }
            }
            Kind::Comp(comp) => {
                let inp = inbuf[0];
                let mut p = [0.0f32; 5];
                for (i, prm) in params.iter_mut().enumerate() {
                    p[i] = self.pfinal(prm);
                }
                comp.process(&inp, &mut outbuf[0], p, rate as f32);
            }
            Kind::Conv(cv) => {
                let inp = inbuf[0];
                let out = &mut outbuf[0];
                let Some(kernel) = cv.kernel.clone() else {
                    out.zero(inp.ch);
                    return;
                };
                let rch = kernel.parts.len();
                let och = if inp.ch == 1 && rch == 1 { 1 } else { 2 };
                out.zero(och);
                for c in 0..och {
                    let src = &inp.d[if inp.ch > 1 { c } else { 0 }];
                    let parts = &kernel.parts[if rch > 1 { c } else { 0 }];
                    let mut o = [0.0f32; Q];
                    cv.eng[c].run(parts, src, &mut o);
                    out.d[c] = o;
                }
                out.silent = false;
            }
            Kind::Split => {
                let inp = inbuf[0];
                for (c, o) in outbuf.iter_mut().enumerate() {
                    o.zero(1);
                    if c < inp.ch && !inp.silent {
                        o.d[0] = inp.d[c];
                        o.silent = false;
                    }
                }
            }
            Kind::Merge => {
                let out = &mut outbuf[0];
                out.zero(inbuf.len().clamp(1, 2));
                for (c, b) in inbuf.iter().enumerate().take(2) {
                    if !b.silent {
                        out.d[c] = b.d[0];
                        out.silent = false;
                    }
                }
            }
        }
    }
}

fn node_unconnected(ins: &[Vec<(u32, u8)>]) -> bool {
    ins.iter().all(|v| v.is_empty())
}

