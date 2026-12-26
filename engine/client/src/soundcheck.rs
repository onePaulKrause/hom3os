//! `hom3nfe audiocheck FIXTURES/audio`, the parts that play: a page's live sound through the
//! page runtime and the mixer (a context's beep and its "ended", audio elements from a file,
//! from the page's own markup and from a data: address; volume, mute, pause, loop), the device
//! as the mixer uses it (which output, a monitor unplugged, a device that refuses, one that
//! does not wait), and the device's thread from a page's sound to the bytes it is handed. A
//! check's own port stands in for /dev/hom3/sound; main.rs holds the Chromium comparisons.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::audiofile::{self, Sinc};
use crate::http;
use crate::pagejs::PageJs;
use crate::sound::{self, Device, Port, Sink};

struct T {
    n: usize,
    bad: Vec<String>,
}

impl T {
    fn ok(&mut self, cond: bool, what: &str) {
        self.n += 1;
        if !cond {
            self.bad.push(what.to_string());
        }
    }
}

type Fetch = Box<dyn FnMut(&str, &str, Option<&[u8]>, &str, &[(String, String)]) -> Result<http::Resp, String>>;

/// A page's requests answered from the fixtures' folder.
pub fn folder_fetch(dir: &str) -> Fetch {
    let folder = dir.to_string();
    Box::new(move |_m: &str, url: &str, _b: Option<&[u8]>, _c: &str, _h: &[(String, String)]| -> Result<http::Resp, String> {
        let name = url.trim_start_matches('/');
        if name.contains(".mp3") {
            return Err("a file the engine cannot play was fetched".to_string());
        }
        if name.contains("..") || name.contains('/') {
            return Err("not a fixture".to_string());
        }
        match std::fs::read(format!("{}/{}", folder, name)) {
            Ok(body) => Ok(http::Resp { status: 200, headers: vec![("Content-Type".to_string(), "audio/wav".to_string())], body }),
            Err(_) => Ok(http::Resp { status: 404, headers: Vec::new(), body: Vec::new() }),
        }
    })
}

/// What a check page has said so far: the lines of its `<pre id="r">`.
pub fn said(html: &str) -> Vec<String> {
    let body = html.split("<pre id=\"r\"").nth(1).and_then(|t| t.split_once('>')).and_then(|t| t.1.split("</pre>").next()).unwrap_or("");
    body.lines().map(|l| l.to_string()).collect()
}

const SAY: &str = "var lines = [], pre = document.getElementById(\"r\"); function say(s) { lines.push(s); pre.textContent = lines.join(\"\\n\"); }\n";

fn page(script: &str, body: &str) -> Option<PageJs> {
    let html = format!("<!doctype html><html><body><pre id=\"r\"></pre>{}<script src=\"/t.js\"></script></body></html>", body);
    PageJs::load(&html, "/", &[("/t.js".to_string(), format!("(function () {{\n{}{}\n}})();", SAY, script))], 0, "", "")
}

/// Drive a page under the hand-driven clock until it says a line starting with `until` (or
/// `rounds` rounds pass): each round the page is pumped, four quanta of the mix are rendered
/// and the page's clock moves on by as long as they last. Returns its lines and the mix.
fn drive(p: &mut PageJs, fetch: &mut Fetch, until: &str, rounds: usize) -> (Vec<String>, Vec<i16>) {
    let mut mix: Vec<i16> = Vec::new();
    let mut lines: Vec<String> = Vec::new();
    let mut frames = 0u64;
    for _ in 0..rounds {
        if let Some(h) = p.pump_with(&mut **fetch).html {
            lines = said(&h);
        }
        if lines.iter().any(|l| l.starts_with(until)) {
            break;
        }
        mix.extend_from_slice(&sound::render_manual(4));
        frames += 512;
        p.tick(frames / 48);
    }
    (lines, mix)
}

fn s16(v: f32) -> i32 {
    (v.clamp(-1.0, 1.0) * 32767.0).round() as i32
}

/// The first frame at or after `from` where either channel sounds.
fn first_sound(mix: &[i16], from: usize) -> Option<usize> {
    (from..mix.len() / 2).find(|f| mix[2 * f] != 0 || mix[2 * f + 1] != 0)
}

/// Whether the mix from frame `at` on is these frames (left, right), a step either way allowed.
fn holds(mix: &[i16], at: usize, want: &[(i32, i32)]) -> Result<(), String> {
    for (i, w) in want.iter().enumerate() {
        let f = at + i;
        let got = (mix.get(2 * f).copied().unwrap_or(0) as i32, mix.get(2 * f + 1).copied().unwrap_or(0) as i32);
        if (got.0 - w.0).abs() > 2 || (got.1 - w.1).abs() > 2 {
            return Err(format!("frame {} (the {}th of {}) is {:?}, expected {:?}", f, i, want.len(), got, w));
        }
    }
    Ok(())
}

fn silent(mix: &[i16], from: usize, to: usize) -> bool {
    let to = to.min(mix.len() / 2);
    (from..to).all(|f| mix[2 * f] == 0 && mix[2 * f + 1] == 0)
}

/// A 1000 Hz tone at half scale, `frames` long, as the mixer's 16-bit frames.
fn beep(frames: usize) -> Vec<(i32, i32)> {
    (0..frames)
        .map(|i| {
            let v = s16(0.5 * (2.0 * std::f64::consts::PI * 1000.0 * i as f64 / 48000.0).sin() as f32);
            (v, v)
        })
        .collect()
}

/// A file as an audio element plays it at the mixer's rate, at a volume.
fn file_frames(dir: &str, name: &str, volume: f32) -> Vec<(i32, i32)> {
    file_frames_at(dir, name, volume, 1.0)
}

/// The same at a playback rate (2: twice as fast).
fn file_frames_at(dir: &str, name: &str, volume: f32, speed: f64) -> Vec<(i32, i32)> {
    let Ok(bytes) = std::fs::read(format!("{}/{}", dir, name)) else { return Vec::new() };
    let Ok(pcm) = audiofile::decode(&bytes) else { return Vec::new() };
    let ratio = pcm.rate / sound::RATE * speed;
    let k = Sinc::new(ratio);
    let right = if pcm.channels() > 1 { 1 } else { 0 };
    let mut out = Vec::new();
    let mut pos = 0.0f64;
    while pos < pcm.frames() as f64 {
        let at = |c: usize| if ratio == 1.0 { pcm.ch[c][pos as usize] } else { k.at(&pcm.ch[c], pos) };
        out.push((s16(at(0) * volume), s16(at(right) * volume)));
        pos += ratio;
    }
    out
}

/// The playing checks: under the hand-driven clock, what the pages' scripts ask for is what
/// comes out of the mixer, frame for frame, and the pages hear of it as a browser tells them.
pub fn play(dir: &str) -> (usize, Vec<String>) {
    let mut t = T { n: 0, bad: Vec::new() };
    sound::manual_clock();
    let mut fetch = folder_fetch(dir);

    // ---- a context's beep, its "ended", then an element made by the script; an <audio> of the page
    let script = r#"
var ctx = new AudioContext();
say("ctx " + ctx.state + " " + ctx.sampleRate + " " + ctx.currentTime);
var tag = document.getElementById("tag");
say("can " + tag.canPlayType("audio/wav") + "|" + tag.canPlayType("audio/mpeg") + "|" + tag.paused);
tag.addEventListener("canplaythrough", function () { say("tag ready " + tag.duration.toFixed(4) + " " + tag.readyState); });
var o = ctx.createOscillator(), g = ctx.createGain();
o.frequency.value = 1000; g.gain.value = 0.5; o.connect(g); g.connect(ctx.destination);
o.start(0.02); o.stop(0.07);
o.onended = function () {
  say("osc ended " + (ctx.currentTime >= 0.07 ? "after" : "before") + " its stop");
  var a = new Audio("/w44k16s.wav");
  ["loadedmetadata", "canplaythrough", "play", "playing", "pause", "ended", "error"].forEach(function (t) {
    a.addEventListener(t, function () { say("a " + t + " " + (a.duration || 0).toFixed(4) + " " + a.currentTime.toFixed(4) + " " + a.paused + " " + a.ended); });
  });
  a.play().then(function () { say("a play kept"); }, function (e) { say("a play refused " + e.name); });
  window.keep = a;
};
"#;
    match page(script, "<audio id=\"tag\" src=\"/w48k32m.wav\"></audio>") {
        None => t.ok(false, "the page runtime did not start"),
        Some(mut p) => {
            let before = t.bad.len();
            let (lines, mix) = drive(&mut p, &mut fetch, "a ended", 400);
            let has = |s: &str| lines.iter().any(|l| l == s);
            t.ok(has("ctx running 48000 0"), "a new AudioContext runs at 48000 Hz from time 0");
            t.ok(has("can maybe||true"), "canPlayType: WAV maybe, MP3 not yet; an element starts paused");
            t.ok(has("tag ready 0.0250 4"), "the page's own <audio> loads its file (duration, readyState)");
            t.ok(silent(&mix, 0, 960), "nothing sounds before the beep's start");
            match holds(&mix, 960, &beep(2400)) {
                Ok(()) => t.ok(true, ""),
                Err(e) => t.ok(false, &format!("the beep (1000 Hz from 0.02 s to 0.07 s): {}", e)),
            }
            t.ok(has("osc ended after its stop"), "the oscillator's ended event comes after its stop");
            let want = file_frames(dir, "w44k16s.wav", 1.0);
            t.ok(want.len() == 2400, "a 44100 Hz file of 0.05 s is 2400 frames at the mixer's rate");
            let lead = want.iter().position(|w| w.0 != 0 || w.1 != 0).unwrap_or(0);
            match first_sound(&mix, 3360) {
                None => t.ok(false, "the element made by the script never sounded"),
                Some(f) => {
                    let at = f - lead.min(f);
                    t.ok(at % 128 == 0, "an element starts on a quantum");
                    match holds(&mix, at, &want) {
                        Ok(()) => t.ok(true, ""),
                        Err(e) => t.ok(false, &format!("the 44100 Hz file through an element: {}", e)),
                    }
                    t.ok(silent(&mix, 3360, at) && silent(&mix, at + want.len(), usize::MAX), "silence between the beep and the file, and after the file");
                }
            }
            let order = |a: &str, b: &str| match (lines.iter().position(|l| l.starts_with(a)), lines.iter().position(|l| l.starts_with(b))) {
                (Some(x), Some(y)) => x < y,
                _ => false,
            };
            t.ok(has("a play 0.0000 0.0000 false false") && order("a play ", "a loadedmetadata"), "play() before the file is there: \"play\" at once, not paused");
            t.ok(has("a loadedmetadata 0.0500 0.0000 false false"), "loadedmetadata with the duration");
            t.ok(order("a canplaythrough", "a playing") && has("a play kept"), "playing follows canplaythrough; play()'s promise is kept");
            t.ok(has("a ended 0.0500 0.0500 true true") && order("a pause", "a ended"), "at the end: pause, then ended, at the duration");
            t.ok(!lines.iter().any(|l| l.contains("error") || l.contains("refused")), "no error on the way");
            if t.bad.len() > before {
                t.bad.push(format!("(the page said: {})", lines.join(" / ")));
            }
        }
    }

    // ---- an element's controls: volume, pause, mute, going on; then a looping sound from a data: address
    let script = r#"
var a = new Audio("/w48k16s.wav"), once = false;
a.volume = 0.5;
a.addEventListener("canplaythrough", function () {
  if (once) return; once = true;
  a.play();
  setTimeout(function () {
    a.pause(); say("paused " + Math.round(a.currentTime * 48000) + " " + a.paused);
    setTimeout(function () {
      a.muted = true; a.play();
      setTimeout(function () { a.muted = false; say("unmuted " + Math.round(a.currentTime * 48000)); }, 12);
    }, 30);
  }, 15);
});
a.addEventListener("ended", function () {
  say("first ended");
  var n = 64, b = new Uint8Array(44 + n * 2), v = new DataView(b.buffer), i;
  "RIFF".split("").forEach(function (c, k) { b[k] = c.charCodeAt(0); });
  v.setUint32(4, 36 + n * 2, true);
  "WAVEfmt ".split("").forEach(function (c, k) { b[8 + k] = c.charCodeAt(0); });
  v.setUint32(16, 16, true); v.setUint16(20, 1, true); v.setUint16(22, 1, true); v.setUint32(24, 48000, true); v.setUint32(28, 96000, true); v.setUint16(32, 2, true); v.setUint16(34, 16, true);
  "data".split("").forEach(function (c, k) { b[36 + k] = c.charCodeAt(0); });
  v.setUint32(40, n * 2, true);
  for (i = 0; i < n; i++) v.setInt16(44 + i * 2, (i + 1) * 300, true);
  var s = ""; for (i = 0; i < b.length; i++) s += String.fromCharCode(b[i]);
  var l = new Audio("data:audio/wav;base64," + btoa(s));
  l.loop = true;
  l.play().then(function () { say("loop playing " + Math.round(l.duration * 48000)); });
  setTimeout(function () { l.pause(); say("loop paused " + l.paused + " " + (l.currentTime < l.duration)); say("end"); }, 40);
  window.keep = l;
});
"#;
    match page(script, "") {
        None => t.ok(false, "the page runtime did not start"),
        Some(mut p) => {
            let before = t.bad.len();
            let (lines, mix) = drive(&mut p, &mut fetch, "end", 600);
            let num = |pre: &str| lines.iter().find(|l| l.starts_with(pre)).and_then(|l| l[pre.len()..].split(' ').next().and_then(|v| v.parse::<usize>().ok()));
            let want = file_frames(dir, "w48k16s.wav", 0.5);
            let (p1, p2) = (num("paused ").unwrap_or(0), num("unmuted ").unwrap_or(0));
            t.ok(want.len() == 2400 && p1 > 0 && p1 % 128 == 0 && p2 > p1 && p2 < 2400, "pause() and the mute report where the element is");
            t.ok(lines.iter().any(|l| l.starts_with("paused ") && l.ends_with(" true")), "paused is true after pause()");
            let f0 = first_sound(&mix, 0).unwrap_or(0);
            match holds(&mix, f0, &want[..p1.min(want.len())]) {
                Ok(()) => t.ok(true, ""),
                Err(e) => t.ok(false, &format!("the file at volume 0.5 up to the pause: {}", e)),
            }
            let f1 = first_sound(&mix, f0 + p1).unwrap_or(0);
            t.ok(f1 >= f0 + p1 + (p2 - p1.min(p2)), "paused, then playing muted: silence for at least as long as it played muted");
            match holds(&mix, f1, &want[p2.min(want.len())..]) {
                Ok(()) => t.ok(true, ""),
                Err(e) => t.ok(false, &format!("after the mute the file goes on from where it had got to: {}", e)),
            }
            let after = f1 + want.len() - p2.min(want.len());
            t.ok(lines.iter().any(|l| l == "loop playing 64"), "a WAV from a data: address plays (64 frames long)");
            match first_sound(&mix, after) {
                None => t.ok(false, "the looping sound was never heard"),
                Some(f2) => {
                    let run = (f2..mix.len() / 2).take_while(|f| mix[2 * f] != 0).count();
                    let ramp: Vec<(i32, i32)> = (0..run).map(|i| (((i % 64) as i32 + 1) * 300, ((i % 64) as i32 + 1) * 300)).collect();
                    t.ok(run >= 4 * 64 && run % 128 == 0, "the loop goes round until it is paused");
                    match holds(&mix, f2, &ramp) {
                        Ok(()) => t.ok(true, ""),
                        Err(e) => t.ok(false, &format!("the looping ramp: {}", e)),
                    }
                    t.ok(silent(&mix, f2 + run, usize::MAX), "nothing sounds after the loop is paused");
                }
            }
            t.ok(lines.iter().any(|l| l == "loop paused true true"), "a paused loop is paused, inside its length");
            if t.bad.len() > before {
                t.bad.push(format!("(the page said: {})", lines.join(" / ")));
            }
        }
    }

    // ---- an element played into a context's graph (createMediaElementSource), then one at twice the speed
    let script = r#"
var ctx = new AudioContext(), a = new Audio("/w48k16s.wav"), src = ctx.createMediaElementSource(a), g = ctx.createGain();
g.gain.value = 0.25; src.connect(g); g.connect(ctx.destination);
a.addEventListener("ended", function () {
  say("routed ended");
  var b = new Audio("/w48k16s.wav"); b.playbackRate = 2;
  b.addEventListener("ended", function () { say("fast ended " + b.currentTime.toFixed(4) + " " + b.playbackRate); say("end"); });
  b.play(); window.keep2 = b;
});
a.play(); window.keep = [ctx, a, src, g];
"#;
    match page(script, "") {
        None => t.ok(false, "the page runtime did not start"),
        Some(mut p) => {
            let before = t.bad.len();
            let (lines, mix) = drive(&mut p, &mut fetch, "end", 400);
            let want = file_frames(dir, "w48k16s.wav", 0.25);
            let f0 = first_sound(&mix, 0).unwrap_or(0);
            match holds(&mix, f0, &want) {
                Ok(()) => t.ok(f0 % 128 == 0, "an element played into a context starts on a quantum"),
                Err(e) => t.ok(false, &format!("an element played into a context's graph, through a gain of a quarter (heard once, not twice): {}", e)),
            }
            let fast = file_frames_at(dir, "w48k16s.wav", 1.0, 2.0);
            let f1 = first_sound(&mix, f0 + want.len()).unwrap_or(0);
            t.ok(fast.len() == 1200 && lines.iter().any(|l| l == "fast ended 0.0500 2"), "at twice the speed the file takes half as long and ends at its own length");
            match holds(&mix, f1, &fast) {
                Ok(()) => t.ok(silent(&mix, f0 + want.len(), f1) && silent(&mix, f1 + fast.len(), usize::MAX), "silence between the two and after"),
                Err(e) => t.ok(false, &format!("the file at twice the speed: {}", e)),
            }
            if t.bad.len() > before {
                t.bad.push(format!("(the page said: {})", lines.join(" / ")));
            }
        }
    }

    // ---- what is not there, and what is not built: the page is told as a browser tells it
    let script = r#"
var a = new Audio("/none.wav"), b = new Audio("/cases.js"), c = new Audio("/song.mp3?v=2");
a.addEventListener("error", function () { say("a error " + a.error.code + " " + a.networkState); });
b.addEventListener("error", function () { say("b error " + b.error.code); });
c.addEventListener("error", function () { say("c error " + c.error.code + " " + c.error.message); });
a.play().then(function () { say("a played"); }, function (e) { say("a refused " + e.name); });
b.play().then(function () { say("b played"); }, function (e) { say("b refused " + e.name); });
c.play().then(function () { say("c played"); }, function (e) { say("c refused " + e.name); });
var ctx = new AudioContext();
ctx.decodeAudioData(new Uint8Array([1, 2, 3, 4]).buffer).then(function () { say("junk decoded"); }, function (e) { say("junk refused " + e.name); });
setTimeout(function () { say("end"); }, 60);
"#;
    match page(script, "") {
        None => t.ok(false, "the page runtime did not start"),
        Some(mut p) => {
            let before = t.bad.len();
            let (lines, mix) = drive(&mut p, &mut fetch, "end", 200);
            let has = |s: &str| lines.iter().any(|l| l == s);
            t.ok(has("a error 4 3") && has("a refused NotSupportedError"), "a file that is not there: error 4, play() refused");
            t.ok(has("b error 4") && has("b refused NotSupportedError"), "a file that is no sound: error 4, play() refused");
            t.ok(has("c error 4 mp3 sound is not built yet (WAV plays)") && has("c refused NotSupportedError"), "an MP3 by its name: not fetched, error 4 that says why, play() refused");
            t.ok(has("junk refused EncodingError"), "decodeAudioData of bytes that are no sound: EncodingError");
            t.ok(silent(&mix, 0, usize::MAX), "and nothing sounds");
            if t.bad.len() > before {
                t.bad.push(format!("(the page said: {})", lines.join(" / ")));
            }
        }
    }

    // ---- the whole surface a page's script may touch answers as a browser's does (nothing throws)
    let script = r#"
var ctx = new (window.AudioContext || window.webkitAudioContext)({ latencyHint: "interactive", sampleRate: 48000 }), probs = [];
function t(name, f) { try { f(); } catch (e) { probs.push(name + ": " + e.name + " " + e.message); } }
t("context", function () { var x = [ctx.state, ctx.sampleRate, ctx.currentTime, ctx.baseLatency, ctx.outputLatency, ctx.destination.maxChannelCount, ctx.destination.channelCount, ctx.listener, ctx.audioWorklet]; ctx.onstatechange = function () {}; ctx.addEventListener("statechange", function () {}); if (typeof ctx.getOutputTimestamp().contextTime !== "number") throw new Error("no contextTime"); });
t("resume", function () { ctx.resume().then(function () {}); ctx.suspend().then(function () { return ctx.resume(); }).then(function () { say("resumed " + ctx.state); }); });
t("factories", function () {
  ["createGain", "createOscillator", "createBufferSource", "createConstantSource", "createBiquadFilter", "createDelay", "createStereoPanner", "createWaveShaper", "createDynamicsCompressor", "createConvolver", "createAnalyser", "createPanner", "createChannelSplitter", "createChannelMerger"].forEach(function (k) { var n = ctx[k](); if (!n || typeof n.connect !== "function") throw new Error(k); n.connect(ctx.destination); n.disconnect(); });
});
t("constructors", function () {
  new GainNode(ctx, { gain: 0.5 }); new OscillatorNode(ctx, { type: "square", frequency: 220, detune: 5 }); new AudioBufferSourceNode(ctx, { loop: true }); new BiquadFilterNode(ctx, { type: "highpass", frequency: 300, Q: 2 });
  new DelayNode(ctx, { delayTime: 0.1, maxDelayTime: 2 }); new StereoPannerNode(ctx, { pan: -0.5 }); new AnalyserNode(ctx, { fftSize: 256 }); new ConstantSourceNode(ctx, { offset: 0.5 }); new AudioBuffer({ length: 10, sampleRate: 48000 });
  new PeriodicWave(ctx, { real: [0, 0], imag: [0, 1] }); new DynamicsCompressorNode(ctx, { threshold: -20 }); new WaveShaperNode(ctx, { curve: new Float32Array([-1, 1]) }); new ConvolverNode(ctx, {}); new ChannelMergerNode(ctx, { numberOfInputs: 2 }); new ChannelSplitterNode(ctx, { numberOfOutputs: 2 }); new PannerNode(ctx, { positionX: 1 });
});
t("panner", function () { var p = ctx.createPanner(), l = ctx.listener; p.panningModel = "HRTF"; p.distanceModel = "inverse"; p.refDistance = 1; p.maxDistance = 100; p.rolloffFactor = 1; p.coneInnerAngle = 360; p.setPosition(1, 0, 0); p.setOrientation(0, 0, -1); p.positionX.value = 2; p.positionX.setValueAtTime(1, ctx.currentTime); l.positionX.value = 0; l.forwardZ.value = -1; l.upY.value = 1; l.setPosition(0, 0, 0); l.setOrientation(0, 0, -1, 0, 1, 0); });
t("parameters", function () { var g = ctx.createGain().gain, now = ctx.currentTime; g.value = 0.5; g.setValueAtTime(0.5, now); g.linearRampToValueAtTime(1, now + 0.1); g.exponentialRampToValueAtTime(0.01, now + 0.2); g.setTargetAtTime(0, now + 0.3, 0.1); g.setValueCurveAtTime(new Float32Array([0, 1, 0]), now + 1, 0.5); g.cancelScheduledValues(now + 2); g.cancelAndHoldAtTime(now + 0.05); var x = [g.defaultValue, g.minValue, g.maxValue, g.automationRate]; g.automationRate = "k-rate"; });
t("oscillator", function () { var o = ctx.createOscillator(); o.type = "triangle"; o.setPeriodicWave(ctx.createPeriodicWave(new Float32Array([0, 1]), new Float32Array([0, 0]), { disableNormalization: true })); o.onended = null; o.start(); o.stop(ctx.currentTime + 0.01); });
t("buffers", function () { var b = ctx.createBuffer(2, 100, 22050); b.getChannelData(1)[5] = 0.5; b.copyToChannel(new Float32Array(10), 0, 2); b.copyFromChannel(new Float32Array(10), 1); var s = ctx.createBufferSource(); s.buffer = b; s.playbackRate.value = 1.5; s.detune.value = 100; s.loop = true; s.loopStart = 0.001; s.loopEnd = 0.003; s.start(0, 0.001, 0.002); s.stop(ctx.currentTime + 0.01); });
t("nodes", function () { var g = ctx.createGain(), x = [g.context === ctx, g.numberOfInputs, g.numberOfOutputs, g.channelCount, g.channelCountMode, g.channelInterpretation]; g.channelCount = 1; g.channelCountMode = "explicit"; g.channelInterpretation = "discrete"; g.addEventListener("x", function () {}); g.connect(ctx.createGain().gain); if (g.connect(ctx.destination, 0, 0) !== ctx.destination) throw new Error("connect does not give its target back"); g.disconnect(ctx.destination); });
t("analyser", function () { var a = ctx.createAnalyser(); a.fftSize = 64; a.getByteFrequencyData(new Uint8Array(a.frequencyBinCount)); a.getByteTimeDomainData(new Uint8Array(64)); a.getFloatFrequencyData(new Float32Array(32)); a.getFloatTimeDomainData(new Float32Array(64)); });
t("filter", function () { ctx.createBiquadFilter().getFrequencyResponse(new Float32Array([100, 1000]), new Float32Array(2), new Float32Array(2)); });
t("element", function () { var a = document.createElement("audio"); a.preload = "none"; a.crossOrigin = "anonymous"; a.controls = false; a.autoplay = false; var x = [a.paused, a.ended, a.duration, a.currentTime, a.volume, a.muted, a.loop, a.readyState, a.networkState, a.error, a.src, a.currentSrc, a.buffered.length, a.played.length, a.seekable.length, a.canPlayType("audio/ogg; codecs=vorbis")]; a.volume = 0.3; a.muted = true; a.currentTime = 0; a.pause(); a.load(); a.onended = a.oncanplaythrough = a.onerror = a.onloadeddata = function () {}; a.addEventListener("timeupdate", function () {}); a.removeAttribute("src"); document.body.appendChild(a); a.remove(); });
t("other nodes", function () { var d = ctx.createMediaStreamDestination(), sp = ctx.createScriptProcessor(1024, 1, 1); sp.onaudioprocess = function () {}; sp.connect(ctx.destination); if (!d.stream) throw new Error("no stream"); });
t("offline", function () { var o = new (window.OfflineAudioContext || window.webkitOfflineAudioContext)(1, 128, 44100); o.oncomplete = function (e) { say("offline complete " + e.renderedBuffer.length); }; o.startRendering().then(function (b) { say("offline " + b.length + " " + b.sampleRate); }); });
t("decode", function () { ctx.decodeAudioData(new ArrayBuffer(8), function () {}, function () { say("decode failure told to its callback"); }); });
t("speech", function () { window.speechSynthesis.cancel(); var u = new SpeechSynthesisUtterance("hi"); u.rate = 1; window.speechSynthesis.speak(u); window.speechSynthesis.getVoices(); });
t("close", function () { var c2 = new AudioContext(); c2.close().then(function () { say("closed " + c2.state); }); });
say(probs.length ? "PROBLEMS " + probs.join(" | ") : "surface ok");
setTimeout(function () { say("end"); }, 60);
"#;
    match page(script, "") {
        None => t.ok(false, "the page runtime did not start"),
        Some(mut p) => {
            let (lines, _mix) = drive(&mut p, &mut fetch, "end", 200);
            let has = |s: &str| lines.iter().any(|l| l == s);
            let said = lines.iter().find(|l| l.starts_with("PROBLEMS")).cloned().unwrap_or_default();
            t.ok(has("surface ok"), &format!("every factory, constructor, property and call a page's script may use answers ({})", said));
            t.ok(has("resumed running") && has("closed closed"), "suspend, resume and close keep their promises");
            t.ok(has("offline 128 44100") && has("offline complete 128"), "an offline render at another rate: its promise and its complete event");
            t.ok(has("decode failure told to its callback"), "decodeAudioData's older form: the failure goes to its callback");
            if !has("surface ok") || !has("end") {
                t.bad.push(format!("(the page said: {})", lines.join(" / ")));
            }
        }
    }
    (t.n, t.bad)
}

// ------------------------------------------------------------------------ the device

#[derive(Default)]
struct Board {
    present: u32,
    rates: u32,
    channels: u32,
    info_refused: bool,
    set_refused: bool,
    sets: Vec<[u32; 4]>,
    taken: Vec<u8>,
    /// bytes one write takes at most (0: all of them)
    most: usize,
    /// writes still to refuse, and what the outputs are once the first of them has
    refuse: usize,
    then_present: Option<u32>,
    /// it tells how much it has played (SOUND_STATE): it plays at 48000 frames a second from
    /// the first write on, never more than it was given; the most it ever held is kept
    tells: bool,
    began: Option<Instant>,
    most_held: u64,
}

/// A stand-in for /dev/hom3/sound: it takes what it is given at once (it never waits).
#[derive(Clone)]
struct Mock(Arc<Mutex<Board>>);

impl Mock {
    fn new(present: u32) -> Mock {
        Mock(Arc::new(Mutex::new(Board { present, rates: 3, channels: 2, ..Default::default() })))
    }
    fn b(&self) -> std::sync::MutexGuard<'_, Board> {
        match self.0.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        }
    }
    fn frames(&self) -> Vec<i16> {
        self.b().taken.chunks(2).filter(|c| c.len() == 2).map(|c| i16::from_le_bytes([c[0], c[1]])).collect()
    }
}

impl Port for Mock {
    fn info(&mut self) -> Option<[u32; 8]> {
        let b = self.b();
        if b.info_refused {
            return None;
        }
        Some([1, b.present, b.rates, b.channels, 1024, 4, 0, 0])
    }
    fn set(&mut self, set: [u32; 4]) -> bool {
        let mut b = self.b();
        if b.set_refused {
            return false;
        }
        b.sets.push(set);
        true
    }
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let mut b = self.b();
        if b.refuse > 0 {
            b.refuse -= 1;
            if let Some(p) = b.then_present.take() {
                b.present = p;
            }
            return Err(std::io::Error::from_raw_os_error(19));
        }
        let n = if b.most == 0 { bytes.len() } else { bytes.len().min(b.most) };
        b.taken.extend_from_slice(&bytes[..n]);
        if b.began.is_none() {
            b.began = Some(Instant::now());
        }
        Ok(n)
    }
    fn played(&mut self) -> Option<u64> {
        let mut b = self.b();
        if !b.tells {
            return None;
        }
        let given = (b.taken.len() / 4) as u64;
        let played = b.began.map(|t| ((t.elapsed().as_secs_f64() * 48000.0) as u64).min(given)).unwrap_or(0);
        b.most_held = b.most_held.max(given - played);
        Some(played)
    }
}

/// The device checks: the mixer's side of /dev/hom3/sound against a stand-in.
pub fn device() -> (usize, Vec<String>) {
    let mut t = T { n: 0, bad: Vec::new() };
    let block: Vec<i16> = (0..1024).map(|i| (i * 37 - 9000) as i16).collect();
    let bytes: Vec<u8> = block.iter().flat_map(|v| v.to_le_bytes()).collect();

    // which output
    let m = Mock::new(0b001);
    let mut d = Device::new(m.clone());
    d.pick();
    t.ok(d.output() == Some(0) && m.b().sets == vec![[0, 48000, 65535, 0]], "HDMI alone: SOUND_SET names it, 48000 Hz, full volume, not muted");
    t.ok(d.said.iter().any(|l| l.contains("playing on HDMI")), "and says so");
    let m = Mock::new(0b111);
    let mut d = Device::new(m.clone());
    d.pick();
    t.ok(d.output() == Some(2), "all three present, the panel is the screen: the speaker");
    d.route(true);
    t.ok(d.output() == Some(0), "the monitor becomes the screen: its HDMI sound");
    d.route(false);
    t.ok(d.output() == Some(2) && m.b().sets.iter().map(|s| s[0]).collect::<Vec<_>>() == vec![2, 0, 2], "the panel again: the speaker again, one SOUND_SET each time");
    d.route(false);
    t.ok(m.b().sets.len() == 3, "nothing is set again when nothing changed");
    let m = Mock::new(0b011);
    let mut d = Device::new(m.clone());
    d.pick();
    t.ok(d.output() == Some(1), "HDMI and the jack, the panel is the screen: the jack");

    // handing a block over: a run begins with silence that holds the device's place (the ring
    // less the block), then the block, whole and in order
    m.b().most = 300;
    let lead = (4 * 1024 - 512) * 4;
    let went = d.write(&block);
    t.ok(went && m.b().taken.len() == lead + bytes.len() && m.b().taken[..lead].iter().all(|b| *b == 0), "a run begins with the ring's worth of silence less a block");
    t.ok(m.b().taken[lead..] == bytes[..], "a block in short writes arrives whole, little-endian, in order");
    let went = d.write(&block);
    t.ok(went && m.b().taken.len() == lead + 2 * bytes.len() && m.b().taken[lead + bytes.len()..] == bytes[..], "the next block follows it with nothing between");

    // the output goes while a block is handed over (a monitor unplugged)
    let m = Mock::new(0b001);
    let mut d = Device::new(m.clone());
    d.pick();
    {
        let mut b = m.b();
        b.most = 1000;
        b.refuse = 1;
        b.then_present = Some(0b010);
    }
    let went = d.write(&block);
    t.ok(went && d.output() == Some(1) && m.b().sets.last() == Some(&[1, 48000, 65535, 0]), "refused once and another output is there: the sound moves to it");
    t.ok(m.b().taken.len() == lead + bytes.len() && m.b().taken[lead..] == bytes[..], "and the block still arrives whole");
    t.ok(d.said.iter().any(|l| l.contains("refused the sound")) && d.said.iter().any(|l| l.contains("playing on the jack")), "both are said");

    // no output left
    {
        let mut b = m.b();
        b.taken.clear();
        b.refuse = 1;
        b.then_present = Some(0);
    }
    let t0 = Instant::now();
    let went = d.write(&block);
    t.ok(went && d.output().is_none() && d.said.iter().any(|l| l.contains("no output is present now")), "refused and nothing else is there: the mixer goes on, nothing plays");
    let went = d.write(&block);
    t.ok(went && m.b().taken.is_empty(), "with no output a block is dropped");
    t.ok(t0.elapsed() >= Duration::from_millis(9), "and the time it would have taken is waited (the mixer keeps time)");
    m.b().present = 0b100;
    d.pick();
    t.ok(d.output() == Some(2), "an output is back: it is used");

    // a device that keeps refusing
    m.b().refuse = 2;
    t.ok(!d.write(&block) && d.said.iter().any(|l| l.contains("refused the sound again")), "refused twice running: the device is left alone");

    // a device the engine cannot use
    let m = Mock::new(0b001);
    m.b().rates = 2;
    t.ok(Device::new(m.clone()).info().err().map(|e| e.contains("no 48000 Hz stereo")).unwrap_or(false), "no 48000 Hz: not used, and why");
    m.b().rates = 1;
    m.b().channels = 1;
    t.ok(Device::new(m.clone()).info().is_err(), "not stereo: not used");
    m.b().info_refused = true;
    t.ok(Device::new(m.clone()).info() == Err("SOUND_INFO refused".to_string()), "SOUND_INFO refused: not used");
    let m = Mock::new(0b001);
    m.b().set_refused = true;
    let mut d = Device::new(m.clone());
    d.pick();
    t.ok(d.output().is_none() && d.said.iter().any(|l| l.contains("SOUND_SET refused")), "SOUND_SET refused: nothing plays, and why");
    t.ok(sound::pick_output(0, false).is_none() && sound::pick_output(0b001, false) == Some(0) && sound::pick_output(0b110, true) == Some(2), "the order: the monitor's own sound when it is the screen, else speaker, jack, HDMI");

    // a device whose write does not wait: the mixer is held to the clock all the same
    let m = Mock::new(0b001);
    let mut d = Device::new(m.clone());
    d.pick();
    let quiet = vec![0i16; 1024];
    let t0 = Instant::now();
    for _ in 0..47 {
        d.write(&quiet);
    }
    let took = t0.elapsed().as_secs_f64();
    // 47 blocks are 0.501 s of sound; the first goes at once (the ring is held full: 4 x 1024 frames)
    t.ok(took > 0.44 && took < 0.9, &format!("half a second of sound takes half a second to hand over (took {:.2} s)", took));
    t.ok(m.b().taken.len() == lead + 47 * 2048, "and all of it arrives");
    t.ok(d.full() == 4096 && d.lead() < 0.03, "the mixer's time runs a block ahead of the clock, no more");

    // a device that tells how much it has played: the pace is kept by that
    let m = Mock::new(0b001);
    m.b().tells = true;
    let mut d = Device::new(m.clone());
    d.pick();
    let t0 = Instant::now();
    for _ in 0..47 {
        d.write(&quiet);
    }
    let took = t0.elapsed().as_secs_f64();
    let most = m.b().most_held;
    t.ok(took > 0.44 && took < 0.9, &format!("with SOUND_STATE the same half second takes half a second (took {:.2} s)", took));
    t.ok(most <= 4096 + 512, &format!("and the device never holds more than its ring and a block (held {} frames at most)", most));
    std::thread::sleep(Duration::from_millis(150));
    let before = m.b().taken.len();
    d.write(&quiet);
    t.ok(m.b().taken.len() == before + lead + 2048, "after it has played out, the next block begins a new run (silence first)");
    (t.n, t.bad)
}

/// The thread checks: a page's beep through the device's thread to the bytes the device is
/// handed; the thread resting and waking; the screen moving; the device failing under it.
pub fn thread(dir: &str) -> (usize, Vec<String>) {
    let mut t = T { n: 0, bad: Vec::new() };
    let mut fetch = folder_fetch(dir);
    let m = Mock::new(0b101);
    let line = sound::start_device(m.clone());
    t.ok(line.contains("playing on the speaker") && line.contains("ring 4 x 1024 frames"), &format!("the device's start line names the output and the ring (said: {})", line));
    let script = r#"
var ctx = new AudioContext(), t0 = Date.now();
function beep(tag, then) {
  var o = ctx.createOscillator(), g = ctx.createGain();
  o.frequency.value = 1000; g.gain.value = 0.5; o.connect(g); g.connect(ctx.destination);
  var t = Math.ceil((ctx.currentTime + 0.05) * 375) / 375; o.start(t); o.stop(t + 0.05);
  o.onended = function () { say(tag + " ended"); if (then) then(); };
  say(tag + " at " + Math.round(t * 48000) + " clock " + Math.round(ctx.currentTime * 1000) + " wall " + (Date.now() - t0));
}
beep("one", function () { setTimeout(function () { beep("two", function () { setTimeout(function () { beep("three", function () { say("end"); }); }, 1300); }); }, 1300); });
"#;
    let Some(mut p) = page(script, "") else {
        t.ok(false, "the page runtime did not start");
        return (t.n, t.bad);
    };
    let t0 = Instant::now();
    let mut lines: Vec<String> = Vec::new();
    let (mut moved, mut failed) = (false, false);
    while t0.elapsed() < Duration::from_secs(12) {
        if let Some(h) = p.pump_with(&mut *fetch).html {
            lines = said(&h);
        }
        let has = |s: &str| lines.iter().any(|l| l.starts_with(s));
        if has("end") {
            break;
        }
        if has("one ended") && !moved {
            // the monitor becomes the screen while the thread rests or plays
            moved = true;
            sound::route(true);
        }
        if has("two ended") && !failed {
            // the device stops taking sound: the third beep is the mixer's own
            failed = true;
            m.b().refuse = 1000;
        }
        std::thread::sleep(Duration::from_millis(4));
        p.tick(t0.elapsed().as_millis() as u64);
    }
    let has = |s: &str| lines.iter().any(|l| l.starts_with(s));
    t.ok(has("one ended") && has("two ended"), "both beeps played through the device's thread end for the page");
    let got = m.frames();
    let at = |tag: &str| lines.iter().find(|l| l.starts_with(&format!("{} at ", tag))).and_then(|l| l.split(' ').nth(2).and_then(|v| v.parse::<usize>().ok()));
    let nums = |tag: &str| {
        let l = lines.iter().find(|l| l.starts_with(&format!("{} at ", tag))).cloned().unwrap_or_default();
        let w: Vec<f64> = l.split(' ').filter_map(|v| v.parse::<f64>().ok()).collect();
        (w.get(1).copied().unwrap_or(0.0), w.get(2).copied().unwrap_or(-1e9))
    };
    let want = beep(2400);
    // the frames handed to the device are the contexts' frames less what was skipped while the
    // thread rested: each beep is found by its first sound
    match first_sound(&got, 0) {
        None => t.ok(false, "the device was handed no sound"),
        Some(f) => {
            // the tone's first frame is zero (a sine from its start), so the run begins one before
            let s1 = f.saturating_sub(1);
            match holds(&got, s1, &want) {
                Ok(()) => t.ok(true, ""),
                Err(e) => t.ok(false, &format!("the first beep as the device was handed it: {}", e)),
            }
            t.ok(silent(&got, 0, s1), "silence before it");
            match first_sound(&got, s1 + 2400) {
                None => t.ok(false, "the second beep never reached the device (the thread did not wake)"),
                Some(f) => {
                    let s2 = f.saturating_sub(1);
                    match holds(&got, s2, &want) {
                        Ok(()) => t.ok(true, ""),
                        Err(e) => t.ok(false, &format!("the second beep, after the thread had rested: {}", e)),
                    }
                    t.ok(silent(&got, s1 + 2400, s2) && silent(&got, s2 + 2400, usize::MAX), "silence between the beeps and after: the third never reached the device that refused");
                    // a second of quiet is still handed over after a sound (its tail), then the thread rests
                    t.ok(s2 - (s1 + 2400) >= 40_000 && s2 - (s1 + 2400) <= 60_000, &format!("about a second of quiet is handed over after a sound, then nothing while the thread rests ({} frames between the beeps)", s2 - (s1 + 2400)));
                }
            }
        }
    }
    // the page's clock: a context's time is the wall's, resting or not
    let (c2, w2) = nums("two");
    t.ok(at("two").is_some() && (c2 - w2).abs() < 150.0, &format!("the context's clock keeps the wall's time through the rest (clock {} ms, wall {} ms at the second beep)", c2, w2));
    let sets: Vec<u32> = m.b().sets.iter().map(|s| s[0]).collect();
    t.ok(sets.len() >= 2 && sets[0] == 2 && sets[1..].iter().all(|o| *o == 0), "the screen moved to the monitor: the sound moved to HDMI, told to the thread");
    t.ok(has("three ended") && has("end"), "the device refused the sound: the third beep still plays out for the page, on the mixer's own clock");
    if !t.bad.is_empty() {
        t.bad.push(format!("(the page said: {})", lines.join(" / ")));
    }
    (t.n, t.bad)
}
