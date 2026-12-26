//! Sound as the engine keeps it (PCM, floats), the sound files it reads itself (RIFF/WAVE),
//! and sample-rate conversion as Chromium does it when it decodes a file for a page (a 32-tap
//! windowed sinc). Standard library only; the AUDIO check holds the decoding and the conversion
//! to Chromium's own decodeAudioData, sample for sample (docs/REFERENCE.md, Sound).
//!
//! Where a routine here follows Chromium's own step for step, Chromium's code is copyright The
//! Chromium Authors, Google Inc. and Apple Inc. under BSD terms:
//! THIRD_PARTY_NOTICES.md names the parts and has the terms.

/// Decoded sound: its rate and one run of samples per channel (all the same length).
#[derive(Clone)]
pub struct Pcm {
    pub rate: f64,
    pub ch: Vec<Vec<f32>>,
}

/// The most decoded sound one file may come to (samples over all channels): about 11 minutes
/// of stereo at 48000 Hz. A longer file is refused, not half played.
pub const MAX_SAMPLES: usize = 64 * 1024 * 1024;

impl Pcm {
    pub fn silent(channels: usize, frames: usize, rate: f64) -> Pcm {
        Pcm { rate, ch: (0..channels.max(1)).map(|_| vec![0.0f32; frames]).collect() }
    }
    pub fn frames(&self) -> usize {
        self.ch.first().map(|c| c.len()).unwrap_or(0)
    }
    pub fn channels(&self) -> usize {
        self.ch.len()
    }
    pub fn seconds(&self) -> f64 {
        if self.rate > 0.0 {
            self.frames() as f64 / self.rate
        } else {
            0.0
        }
    }
}

/// What kind of sound file these bytes are, by how they begin: "wav", or the name of a kind
/// the engine does not decode yet ("mp3", "ogg", "flac", "mp4", "webm"), or "".
pub fn sniff(b: &[u8]) -> &'static str {
    if b.len() >= 12 && &b[0..4] == b"RIFF" && &b[8..12] == b"WAVE" {
        return "wav";
    }
    if b.len() >= 4 && &b[0..4] == b"OggS" {
        return "ogg";
    }
    if b.len() >= 4 && &b[0..4] == b"fLaC" {
        return "flac";
    }
    if b.len() >= 12 && &b[4..8] == b"ftyp" {
        return "mp4";
    }
    if b.len() >= 4 && b[0] == 0x1A && b[1] == 0x45 && b[2] == 0xDF && b[3] == 0xA3 {
        return "webm";
    }
    if b.len() >= 3 && (&b[0..3] == b"ID3" || (b[0] == 0xFF && (b[1] & 0xE0) == 0xE0)) {
        return "mp3";
    }
    ""
}

/// The file's sound, or why not (a kind not built yet is named).
pub fn decode(b: &[u8]) -> Result<Pcm, String> {
    match sniff(b) {
        "wav" => decode_wav(b),
        "" => Err("not a sound file the engine knows".to_string()),
        k => Err(format!("{} sound is not built yet (WAV plays)", k)),
    }
}

fn u16le(b: &[u8], at: usize) -> u32 {
    b.get(at..at + 2).map(|s| u16::from_le_bytes([s[0], s[1]]) as u32).unwrap_or(0)
}

fn u32le(b: &[u8], at: usize) -> u32 {
    b.get(at..at + 4).map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]])).unwrap_or(0)
}

/// G.711 A-law and mu-law, a byte to a 16-bit sample.
fn alaw(v: u8) -> i16 {
    let a = v ^ 0x55;
    let seg = ((a & 0x70) >> 4) as i32;
    let mut t = (((a & 0x0F) as i32) << 4) + 8;
    if seg >= 1 {
        t += 0x100;
    }
    if seg > 1 {
        t <<= seg - 1;
    }
    (if a & 0x80 != 0 { t } else { -t }) as i16
}

fn mulaw(v: u8) -> i16 {
    let u = !v;
    let t = ((((u & 0x0F) as i32) << 3) + 0x84) << ((u & 0x70) >> 4);
    (if u & 0x80 != 0 { 0x84 - t } else { t - 0x84 }) as i16
}

/// A whole-number sample as a float the way Chromium makes it: what is below nothing is
/// measured against the lowest value there is, what is above against the highest (so both
/// ends reach exactly 1; the two steps differ by a part in 32768 for 16 bits).
fn unit(v: f32, low: f32, high: f32) -> f32 {
    if v < 0.0 {
        v * (1.0 / low)
    } else {
        v * (1.0 / high)
    }
}

/// RIFF/WAVE: PCM of 8, 16, 24 or 32 bits, floats of 32 or 64, A-law and mu-law; as many
/// channels as it has (eight at most). Samples become floats as Chromium's decoder makes them.
pub fn decode_wav(b: &[u8]) -> Result<Pcm, String> {
    if sniff(b) != "wav" {
        return Err("not a WAV file".to_string());
    }
    let mut at = 12usize;
    let (mut tag, mut chans, mut rate, mut bits) = (0u32, 0usize, 0u32, 0u32);
    let mut data: Option<&[u8]> = None;
    while at + 8 <= b.len() {
        let id = &b[at..at + 4];
        let size = u32le(b, at + 4) as usize;
        let body = at + 8;
        let end = body.saturating_add(size).min(b.len());
        if id == b"fmt " && size >= 16 {
            tag = u16le(b, body);
            chans = u16le(b, body + 2) as usize;
            rate = u32le(b, body + 4);
            bits = u16le(b, body + 14);
            // an extensible header names the real kind in its sub-format
            if tag == 0xFFFE && size >= 26 {
                tag = u16le(b, body + 24);
            }
        } else if id == b"data" {
            // a size of nothing or of everything: written while streaming, the rest is sound
            data = Some(if size == 0 || size == 0xFFFF_FFFF { &b[body.min(b.len())..] } else { &b[body.min(b.len())..end] });
            if tag != 0 {
                break;
            }
        }
        at = body.saturating_add(size).saturating_add(size & 1);
    }
    let Some(data) = data else { return Err("the WAV file has no sound in it".to_string()) };
    if chans == 0 || chans > 8 || !(3000..=768_000).contains(&rate) {
        return Err(format!("a WAV file of {} channels at {} Hz is not played", chans, rate));
    }
    let bytes = match (tag, bits) {
        (1, 8) | (6, 8) | (7, 8) => 1,
        (1, 16) => 2,
        (1, 24) => 3,
        (1, 32) | (3, 32) => 4,
        (3, 64) => 8,
        _ => return Err(format!("a WAV file of kind {} with {} bits is not played", tag, bits)),
    };
    let frames = data.len() / (bytes * chans);
    if frames * chans > MAX_SAMPLES {
        return Err("the sound is too long for the engine to hold whole".to_string());
    }
    let mut ch: Vec<Vec<f32>> = (0..chans).map(|_| Vec::with_capacity(frames)).collect();
    for f in 0..frames {
        for (c, out) in ch.iter_mut().enumerate() {
            let s = &data[(f * chans + c) * bytes..(f * chans + c + 1) * bytes];
            let v = match (tag, bytes) {
                (1, 1) => unit(s[0] as f32 - 128.0, 128.0, 127.0),
                (6, 1) => unit(alaw(s[0]) as f32, 32768.0, 32767.0),
                (7, 1) => unit(mulaw(s[0]) as f32, 32768.0, 32767.0),
                (1, 2) => unit(i16::from_le_bytes([s[0], s[1]]) as f32, 32768.0, 32767.0),
                (1, 3) => (i32::from_le_bytes([0, s[0], s[1], s[2]]) as f32) * (1.0 / 2147483648.0),
                (1, 4) => (i32::from_le_bytes([s[0], s[1], s[2], s[3]]) as f32) * (1.0 / 2147483648.0),
                (3, 4) => f32::from_le_bytes([s[0], s[1], s[2], s[3]]),
                _ => f64::from_le_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]]) as f32,
            };
            out.push(v);
        }
    }
    Ok(Pcm { rate: rate as f64, ch })
}

/// The 32-tap windowed-sinc kernels Chromium converts sample rates with: one for each of 33
/// places between two samples (Blackman window; the cutoff a tenth under the lower rate's half).
pub struct Sinc {
    ratio: f64,
    kern: Vec<f32>,
}

const TAPS: usize = 32;
const PLACES: usize = 32;

impl Sinc {
    /// `ratio`: source frames for each frame made.
    pub fn new(ratio: f64) -> Sinc {
        let (a0, a1, a2) = (0.5 * (1.0 - 0.16), 0.5, 0.5 * 0.16);
        let scale = (if ratio > 1.0 { 1.0 / ratio } else { 1.0 }) * 0.9;
        let half = (TAPS / 2) as f64;
        let mut kern = vec![0.0f32; TAPS * (PLACES + 1)];
        for o in 0..=PLACES {
            let sub = o as f64 / PLACES as f64;
            for i in 0..TAPS {
                let s = scale * std::f64::consts::PI * (i as f64 - half - sub);
                let sinc = if s == 0.0 { 1.0 } else { s.sin() / s } * scale;
                let x = (i as f64 - sub) / TAPS as f64;
                let w = a0 - a1 * (2.0 * std::f64::consts::PI * x).cos() + a2 * (4.0 * std::f64::consts::PI * x).cos();
                kern[i + o * TAPS] = (sinc * w) as f32;
            }
        }
        Sinc { ratio, kern }
    }

    pub fn ratio(&self) -> f64 {
        self.ratio
    }

    /// The sound at a place between samples: `at` in source frames (a frame before the first
    /// or after the last is silence).
    pub fn at(&self, src: &[f32], at: f64) -> f32 {
        self.at_parts(src, 0.0, at)
    }

    /// The same with the place in two parts, a whole block and what is past it (the part
    /// between two frames is taken from `past` alone, with nothing lost to the sum).
    pub fn at_parts(&self, src: &[f32], block: f64, past: f64) -> f32 {
        let whole = past.floor();
        let i = block + whole;
        let virt = (past - whole) * PLACES as f64;
        let o = (virt as usize).min(PLACES - 1);
        let f = virt - o as f64;
        let (k1, k2) = (&self.kern[o * TAPS..(o + 1) * TAPS], &self.kern[(o + 1) * TAPS..(o + 2) * TAPS]);
        let base = i as i64 - (TAPS / 2) as i64;
        let (mut s1, mut s2) = (0.0f32, 0.0f32);
        for t in 0..TAPS {
            let j = base + t as i64;
            if j >= 0 && (j as usize) < src.len() {
                let x = src[j as usize];
                s1 += x * k1[t];
                s2 += x * k2[t];
            }
        }
        ((1.0 - f) * s1 as f64 + f * s2 as f64) as f32
    }
}

/// The sound at another rate, as Chromium converts a decoded file to a page's rate.
pub fn resample(src: &Pcm, to: f64) -> Pcm {
    if src.rate == to || src.rate <= 0.0 || to <= 0.0 {
        return src.clone();
    }
    let ratio = src.rate / to;
    let n = (src.frames() as f64 / ratio) as usize;
    let k = Sinc::new(ratio);
    let mut ch = Vec::with_capacity(src.ch.len());
    for c in &src.ch {
        let mut out = Vec::with_capacity(n);
        // (the place moves on in blocks, of 48 source frames and then of 64, as Chromium's does:
        // the same sums and the same rounding, so a place that lands on a whole frame lands on
        // the same side of it)
        let (mut virt, mut block, mut size) = (0.0f64, 0.0f64, 48.0f64);
        for _ in 0..n {
            while virt >= size {
                virt -= size;
                block += size;
                size = 64.0;
            }
            out.push(k.at_parts(c, block, virt));
            virt += ratio;
        }
        ch.push(out);
    }
    Pcm { rate: to, ch }
}

/// A RIFF/WAVE file of signed 16-bit frames (what the mixer makes), for the PC's capture.
pub fn wav_bytes(rate: u32, channels: u16, s16: &[i16]) -> Vec<u8> {
    let data = s16.len() * 2;
    let mut b = Vec::with_capacity(44 + data);
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&((36 + data) as u32).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&channels.to_le_bytes());
    b.extend_from_slice(&rate.to_le_bytes());
    b.extend_from_slice(&(rate * channels as u32 * 2).to_le_bytes());
    b.extend_from_slice(&(channels * 2).to_le_bytes());
    b.extend_from_slice(&16u16.to_le_bytes());
    b.extend_from_slice(b"data");
    b.extend_from_slice(&(data as u32).to_le_bytes());
    for v in s16 {
        b.extend_from_slice(&v.to_le_bytes());
    }
    b
}
