//! Track effects (FORMAT.md §9): what a whole track is played through.
//!
//! All the types of the format are implemented: `amp`, a guitar amplifier and its speaker cabinet,
//! `reverb`, a room, and the plain ones: `eq`, `filter`, `delay`, `chorus`, `drive`, `compressor`.
//! All are deterministic: only `+ - * /`, `sqrt` and the functions of [`crate::detmath`].
//! All are mono, like the engine.
//!
//! The amplifier is the reason this module exists. A distorted guitar is not the sum of distorted
//! notes: the notes of a chord are added *before* they are clipped, and what the clipping makes of
//! their sum (difference tones, the way a chord "growls") is most of the sound. So the distortion
//! cannot be baked into samples; it has to be applied to the track.

use crate::common::{FilterMode, Svf};
use crate::detmath::{exp2, log2_d, sin_turns, tanh_d};
use serde_json::Value;

/// The effect types this build renders.
pub const FX_TYPES: &[&str] = &["amp", "reverb", "eq", "filter", "delay", "chorus", "drive", "compressor"];

pub trait Fx {
    /// Process a mono buffer in place.
    fn process(&mut self, buf: &mut [f32]);
}

/// An effect from its `{ "type", "params", "bypass" }` description, or `None` when it is bypassed or
/// not one of [`FX_TYPES`].
pub fn build(spec: &Value, sample_rate: f64) -> Option<Box<dyn Fx>> {
    build_in(spec, sample_rate, Context { bpm: 120.0, loop_samples: None })
}

/// What an effect needs to know of the piece it is in.
#[derive(Clone, Copy, Debug)]
pub struct Context {
    /// The tempo: a `delay` given in beats (`timeBeats`) needs it.
    pub bpm: f64,
    /// The piece is rendered as a loop of this many samples, played round and round from the
    /// effect's first sample. An effect that moves by itself (`chorus`) then moves a whole number of
    /// times per round, so that every round is the same.
    pub loop_samples: Option<u64>,
}

/// [`build`] within a piece.
pub fn build_in(spec: &Value, sample_rate: f64, ctx: Context) -> Option<Box<dyn Fx>> {
    if spec.get("bypass").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    let params = spec.get("params").cloned().unwrap_or(Value::Null);
    match spec.get("type").and_then(Value::as_str)? {
        "amp" => Some(Box::new(Amp::new(&params, sample_rate))),
        "reverb" => Some(Box::new(Reverb::new(&params, sample_rate))),
        "eq" => Some(Box::new(Eq::new(&params, sample_rate))),
        "filter" => Some(Box::new(Filter::new(&params, sample_rate))),
        "delay" => Some(Box::new(Delay::new(&params, sample_rate, ctx.bpm))),
        "chorus" => Some(Box::new(Chorus::new(&params, sample_rate, ctx.loop_samples))),
        "drive" => Some(Box::new(Drive::new(&params, sample_rate))),
        "compressor" => Some(Box::new(Compressor::new(&params, sample_rate))),
        _ => None,
    }
}

fn num(p: &Value, key: &str, default: f64, lo: f64, hi: f64) -> f64 {
    p.get(key).and_then(Value::as_f64).filter(|v| v.is_finite()).unwrap_or(default).clamp(lo, hi)
}

fn db(x: f64) -> f64 {
    exp2(x / 20.0 * std::f64::consts::LOG2_10)
}

// ---------------------------------------------------------------- biquad (RBJ cookbook)

#[derive(Clone, Copy, Debug, Default)]
struct Biquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    z1: f64,
    z2: f64,
}

impl Biquad {
    fn norm(b0: f64, b1: f64, b2: f64, a0: f64, a1: f64, a2: f64) -> Self {
        Biquad { b0: b0 / a0, b1: b1 / a0, b2: b2 / a0, a1: a1 / a0, a2: a2 / a0, z1: 0.0, z2: 0.0 }
    }
    fn trig(freq: f64, sr: f64) -> (f64, f64) {
        let t = (freq / sr).clamp(1e-5, 0.49);
        (sin_turns(t), sin_turns(t + 0.25))
    }
    fn lowpass(freq: f64, q: f64, sr: f64) -> Self {
        let (s, c) = Self::trig(freq, sr);
        let al = s / (2.0 * q);
        Self::norm((1.0 - c) / 2.0, 1.0 - c, (1.0 - c) / 2.0, 1.0 + al, -2.0 * c, 1.0 - al)
    }
    fn highpass(freq: f64, q: f64, sr: f64) -> Self {
        let (s, c) = Self::trig(freq, sr);
        let al = s / (2.0 * q);
        Self::norm((1.0 + c) / 2.0, -(1.0 + c), (1.0 + c) / 2.0, 1.0 + al, -2.0 * c, 1.0 - al)
    }
    fn peak(freq: f64, q: f64, gain_db: f64, sr: f64) -> Self {
        let (s, c) = Self::trig(freq, sr);
        let a = db(gain_db / 2.0);
        let al = s / (2.0 * q);
        Self::norm(1.0 + al * a, -2.0 * c, 1.0 - al * a, 1.0 + al / a, -2.0 * c, 1.0 - al / a)
    }
    fn shelf(freq: f64, gain_db: f64, sr: f64, high: bool) -> Self {
        let (s, c) = Self::trig(freq, sr);
        let a = db(gain_db / 2.0);
        let al = s / 2.0 * std::f64::consts::SQRT_2;
        let r = 2.0 * a.sqrt() * al;
        if high {
            Self::norm(
                a * ((a + 1.0) + (a - 1.0) * c + r),
                -2.0 * a * ((a - 1.0) + (a + 1.0) * c),
                a * ((a + 1.0) + (a - 1.0) * c - r),
                (a + 1.0) - (a - 1.0) * c + r,
                2.0 * ((a - 1.0) - (a + 1.0) * c),
                (a + 1.0) - (a - 1.0) * c - r,
            )
        } else {
            Self::norm(
                a * ((a + 1.0) - (a - 1.0) * c + r),
                2.0 * a * ((a - 1.0) - (a + 1.0) * c),
                a * ((a + 1.0) - (a - 1.0) * c - r),
                (a + 1.0) + (a - 1.0) * c + r,
                -2.0 * ((a - 1.0) + (a + 1.0) * c),
                (a + 1.0) + (a - 1.0) * c - r,
            )
        }
    }
    #[inline]
    fn run(&mut self, x: f64) -> f64 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }
}

// ---------------------------------------------------------------- amp

const OS: usize = 4; // the clipping runs at four times the sample rate, so that what it adds above
const TAPS: usize = 48; // half the sample rate is filtered out instead of folding back as hiss

/// A guitar amplifier and speaker cabinet.
///
/// `gain` 0…1 (clean … high gain), `bass` / `mid` / `treble` −1…1, `presence` 0…1,
/// `cabinet` "combo" | "stack" | "none", `levelDb`.
pub struct Amp {
    // into the preamp
    tight: Biquad,
    push: Biquad,
    pre: f64,
    bias: f64,
    stage2: f64,
    // oversampling
    fir: [f64; TAPS],
    up_hist: [f64; TAPS / OS],
    up_pos: usize,
    down_hist: [f64; TAPS],
    down_pos: usize,
    inter: f64,
    inter_coef: f64,
    // after the preamp
    block: Biquad,
    tone: [Biquad; 3],
    power: f64,
    cab: Vec<Biquad>,
    level: f64,
}

impl Amp {
    pub fn new(p: &Value, sr: f64) -> Self {
        let gain = num(p, "gain", 0.3, 0.0, 1.0);
        let bass = num(p, "bass", 0.0, -1.0, 1.0);
        let mid = num(p, "mid", 0.0, -1.0, 1.0);
        let treble = num(p, "treble", 0.0, -1.0, 1.0);
        let presence = num(p, "presence", 0.5, 0.0, 1.0);
        let cabinet = p.get("cabinet").and_then(Value::as_str).unwrap_or("combo");

        // Windowed-sinc low-pass at the original Nyquist, for both directions of the oversampling.
        let mut fir = [0.0; TAPS];
        let centre = (TAPS as f64 - 1.0) / 2.0;
        let mut sum = 0.0;
        for (i, h) in fir.iter_mut().enumerate() {
            let x = (i as f64 - centre) / OS as f64 * 0.92;
            let sinc = if x.abs() < 1e-9 { 1.0 } else { sin_turns(x / 2.0) / (std::f64::consts::PI * x) };
            let w = 0.5 - 0.5 * sin_turns(i as f64 / (TAPS as f64 - 1.0) + 0.25); // Hann
            *h = sinc * w;
            sum += *h;
        }
        for h in fir.iter_mut() {
            *h /= sum;
        }

        let cab = match cabinet {
            "none" => vec![],
            // a closed 4×12: a lower thump, darker on top
            "stack" => vec![
                Biquad::highpass(78.0, 0.95, sr),
                Biquad::peak(105.0, 1.2, 4.5, sr),
                Biquad::peak(430.0, 1.1, -5.0, sr),
                Biquad::peak(1250.0, 1.6, -2.0, sr),
                Biquad::peak(2300.0, 1.5, 5.0 + 3.0 * presence, sr),
                Biquad::peak(3700.0, 2.2, 2.0 + 4.0 * presence, sr),
                Biquad::lowpass(4700.0, 0.85, sr),
                Biquad::lowpass(5200.0, 0.7, sr),
                Biquad::lowpass(9000.0, 0.7, sr),
            ],
            // an open-backed 1×12 or 2×12: lighter in the bass, more air
            _ => vec![
                Biquad::highpass(92.0, 0.8, sr),
                Biquad::peak(130.0, 1.0, 3.0, sr),
                Biquad::peak(480.0, 1.0, -3.5, sr),
                Biquad::peak(2600.0, 1.3, 4.0 + 3.0 * presence, sr),
                Biquad::peak(4200.0, 2.0, 1.5 + 4.0 * presence, sr),
                Biquad::lowpass(5600.0, 0.8, sr),
                Biquad::lowpass(6400.0, 0.7, sr),
                Biquad::lowpass(11000.0, 0.7, sr),
            ],
        };
        Amp {
            // more gain needs less bass going in, or the low strings turn to mud
            tight: Biquad::highpass(70.0 + 110.0 * gain, 0.7, sr),
            push: Biquad::peak(780.0, 0.7, 5.0 * gain, sr),
            pre: db(4.0 + 40.0 * gain),
            bias: 0.12 + 0.1 * gain,
            stage2: 1.0 + 7.0 * gain,
            fir,
            up_hist: [0.0; TAPS / OS],
            up_pos: 0,
            down_hist: [0.0; TAPS],
            down_pos: 0,
            inter: 0.0,
            inter_coef: 1.0 - exp2(-(6500.0 / (sr * OS as f64)) * std::f64::consts::TAU * std::f64::consts::LOG2_E),
            block: Biquad::highpass(25.0, 0.7, sr),
            tone: [
                Biquad::shelf(140.0, 9.0 * bass, sr, false),
                Biquad::peak(650.0, 0.7, 9.0 * mid, sr),
                Biquad::shelf(3200.0, 9.0 * treble, sr, true),
            ],
            power: 1.0 + 1.5 * gain,
            cab,
            // the more it is driven the louder it gets: take that back, so that `gain` is a tone control
            level: db(num(p, "levelDb", 0.0, -40.0, 20.0) - 3.0 - 9.0 * gain),
        }
    }

    #[inline]
    fn clip(&mut self, x: f64) -> f64 {
        // first stage: a valve, which clips one side before the other
        let a = tanh_d(x * self.pre + self.bias) - tanh_d(self.bias);
        // what couples it to the next stage loses the top
        self.inter += self.inter_coef * (a - self.inter);
        // second stage, symmetric
        tanh_d(self.inter * self.stage2)
    }
}

impl Fx for Amp {
    fn process(&mut self, buf: &mut [f32]) {
        let n_up = TAPS / OS;
        for o in buf.iter_mut() {
            let mut x = self.push.run(self.tight.run(*o as f64));
            if !x.is_finite() {
                x = 0.0;
            }
            // up by four
            self.up_hist[self.up_pos] = x;
            let mut y = 0.0;
            for phase in 0..OS {
                let mut u = 0.0;
                for k in 0..n_up {
                    u += self.fir[k * OS + phase] * self.up_hist[(self.up_pos + n_up - k) % n_up];
                }
                let c = self.clip(u * OS as f64);
                // down by four: filter, keep the last of every four
                self.down_hist[self.down_pos] = c;
                if phase == OS - 1 {
                    for j in 0..TAPS {
                        y += self.fir[j] * self.down_hist[(self.down_pos + TAPS - j) % TAPS];
                    }
                }
                self.down_pos = (self.down_pos + 1) % TAPS;
            }
            self.up_pos = (self.up_pos + 1) % n_up;

            y = self.block.run(y);
            for t in self.tone.iter_mut() {
                y = t.run(y);
            }
            y = tanh_d(y * self.power) / self.power; // the power valves give a little too
            for c in self.cab.iter_mut() {
                y = c.run(y);
            }
            *o = (y * self.level) as f32;
        }
    }
}

// ---------------------------------------------------------------- reverb

/// A room: eight damped comb filters in parallel into four all-pass filters (after Schroeder and
/// Moorer; the delay lengths are the well-known Freeverb set). `size` 0…1, `decaySec`, `damping`
/// 0…1, `mix` 0…1.
pub struct Reverb {
    combs: Vec<(Vec<f64>, usize, f64, f64)>, // line, position, feedback, low-pass state
    allpasses: Vec<(Vec<f64>, usize)>,
    damp: f64,
    mix: f64,
    cut: Biquad,
}

impl Reverb {
    pub fn new(p: &Value, sr: f64) -> Self {
        let size = num(p, "size", 0.5, 0.0, 1.0);
        let decay = num(p, "decaySec", 1.2, 0.1, 20.0);
        let scale = sr / 44100.0 * (0.6 + 0.9 * size);
        let combs = [1116.0, 1188.0, 1277.0, 1356.0, 1422.0, 1491.0, 1557.0, 1617.0]
            .iter()
            .map(|len: &f64| {
                let n = ((len * scale) as usize).max(8);
                // fall by 60 dB in `decay` seconds
                let feedback = exp2(-3.0 * std::f64::consts::LOG2_10 * (n as f64 / sr) / decay);
                (vec![0.0; n], 0, feedback, 0.0)
            })
            .collect();
        let allpasses = [556.0, 441.0, 341.0, 225.0].iter().map(|len: &f64| (vec![0.0; ((len * scale) as usize).max(4)], 0)).collect();
        Reverb {
            combs,
            allpasses,
            damp: num(p, "damping", 0.5, 0.0, 1.0) * 0.8,
            mix: num(p, "mix", 0.2, 0.0, 1.0),
            cut: Biquad::highpass(160.0, 0.7, sr), // no rumble in the room
        }
    }
}

impl Fx for Reverb {
    fn process(&mut self, buf: &mut [f32]) {
        for o in buf.iter_mut() {
            let dry = *o as f64;
            let x = self.cut.run(if dry.is_finite() { dry } else { 0.0 }) * 0.06;
            let mut wet = 0.0;
            for (line, pos, feedback, lp) in self.combs.iter_mut() {
                let y = line[*pos];
                *lp = y * (1.0 - self.damp) + *lp * self.damp;
                line[*pos] = x + *lp * *feedback;
                *pos = (*pos + 1) % line.len();
                wet += y;
            }
            for (line, pos) in self.allpasses.iter_mut() {
                let b = line[*pos];
                let y = b - wet;
                line[*pos] = wet + b * 0.5;
                *pos = (*pos + 1) % line.len();
                wet = y;
            }
            *o = (dry * (1.0 - self.mix * 0.35) + wet * self.mix * 2.2) as f32;
        }
    }
}

// ---------------------------------------------------------------- eq

/// Three bands: a low shelf at 250 Hz, a bell at `midFreqHz` (20…20000, default 1000) an octave
/// and a half wide, a high shelf at 4 kHz. `lowGainDb` / `midGainDb` / `highGainDb` −24…24, default 0.
pub struct Eq {
    bands: [Biquad; 3],
}

impl Eq {
    pub fn new(p: &Value, sr: f64) -> Self {
        Eq {
            bands: [
                Biquad::shelf(250.0, num(p, "lowGainDb", 0.0, -24.0, 24.0), sr, false),
                Biquad::peak(num(p, "midFreqHz", 1000.0, 20.0, 20000.0), 0.9, num(p, "midGainDb", 0.0, -24.0, 24.0), sr),
                Biquad::shelf(4000.0, num(p, "highGainDb", 0.0, -24.0, 24.0), sr, true),
            ],
        }
    }
}

impl Fx for Eq {
    fn process(&mut self, buf: &mut [f32]) {
        for o in buf.iter_mut() {
            let mut y = *o as f64;
            if !y.is_finite() {
                y = 0.0;
            }
            for b in self.bands.iter_mut() {
                y = b.run(y);
            }
            *o = y as f32;
        }
    }
}

// ---------------------------------------------------------------- filter

/// A 12 dB/octave filter, the one of `synth.subtractive`: `mode` "lp" | "hp" | "bp" (default lp),
/// `cutoffHz` 20…20000 (default 1000), `resonance` 0…1 (default 0.2; Q from 0.5 to about 12).
pub struct Filter {
    svf: Svf,
    mode: FilterMode,
}

impl Filter {
    pub fn new(p: &Value, sr: f64) -> Self {
        let mut svf = Svf::default();
        svf.set(num(p, "cutoffHz", 1000.0, 20.0, 20000.0), num(p, "resonance", 0.2, 0.0, 1.0), sr);
        let mode = match p.get("mode").and_then(Value::as_str) {
            Some("hp") => FilterMode::Hp,
            Some("bp") => FilterMode::Bp,
            _ => FilterMode::Lp,
        };
        Filter { svf, mode }
    }
}

impl Fx for Filter {
    fn process(&mut self, buf: &mut [f32]) {
        for o in buf.iter_mut() {
            let x = *o as f64;
            *o = self.svf.process(if x.is_finite() { x } else { 0.0 }, self.mode) as f32;
        }
    }
}

// ---------------------------------------------------------------- delay

/// Echoes. `timeBeats` (quarter notes, at the tempo the piece starts with) or, without it, `timeMs`
/// (default 375); the time is kept between 1 ms and 10 s and rounded to whole samples.
/// `feedback` 0…0.95 (default 0.35): how much of each echo is fed back; `mix` 0…1 (default 0.25):
/// 0 is the dry sound alone, 1 the echoes alone. `pingPong` is accepted and has no effect: the
/// engine is mono.
pub struct Delay {
    line: Vec<f64>,
    pos: usize,
    feedback: f64,
    mix: f64,
}

impl Delay {
    pub fn new(p: &Value, sr: f64, bpm: f64) -> Self {
        let beats = p.get("timeBeats").and_then(Value::as_f64).filter(|v| v.is_finite() && *v > 0.0);
        let ms = match beats {
            Some(b) => b * 60000.0 / bpm.clamp(20.0, 400.0),
            None => num(p, "timeMs", 375.0, 1.0, 10000.0),
        };
        let n = ((ms.clamp(1.0, 10000.0) * sr / 1000.0 + 0.5) as usize).max(1);
        Delay { line: vec![0.0; n], pos: 0, feedback: num(p, "feedback", 0.35, 0.0, 0.95), mix: num(p, "mix", 0.25, 0.0, 1.0) }
    }
}

impl Fx for Delay {
    fn process(&mut self, buf: &mut [f32]) {
        for o in buf.iter_mut() {
            let dry = if o.is_finite() { *o as f64 } else { 0.0 };
            let wet = self.line[self.pos];
            self.line[self.pos] = dry + wet * self.feedback;
            self.pos = (self.pos + 1) % self.line.len();
            *o = (dry * (1.0 - self.mix) + wet * self.mix) as f32;
        }
    }
}

// ---------------------------------------------------------------- chorus

/// Two copies of the sound whose delay drifts slowly, a quarter of a cycle apart: mixed with the
/// sound itself they detune and thicken it. `rateHz` 0.01…10 (default 0.8), `depth` 0…1 (default
/// 0.5; the delay swings by up to ±5 ms around 12 ms), `mix` 0…1 (default 0.5: equal parts).
///
/// In a loop the rate is rounded to a whole number of sweeps per round of the loop (at least one),
/// so that the sweep is where it was when the loop comes round.
pub struct Chorus {
    line: Vec<f64>,
    pos: usize,
    /// Samples since the start (in a loop: since the start of the round), and sweeps per sample.
    age: u64,
    period: Option<u64>,
    rate: f64,
    centre: f64,
    swing: f64,
    mix: f64,
}

impl Chorus {
    pub fn new(p: &Value, sr: f64, loop_samples: Option<u64>) -> Self {
        let mut rate = num(p, "rateHz", 0.8, 0.01, 10.0) / sr;
        let period = loop_samples.filter(|n| *n > 0);
        if let Some(n) = period {
            rate = (rate * n as f64 + 0.5).floor().max(1.0) / n as f64;
        }
        Chorus {
            line: vec![0.0; (0.02 * sr) as usize + 4],
            pos: 0,
            age: 0,
            period,
            rate,
            centre: 0.012 * sr,
            swing: 0.005 * sr * num(p, "depth", 0.5, 0.0, 1.0),
            mix: num(p, "mix", 0.5, 0.0, 1.0),
        }
    }
    #[inline]
    fn tap(&self, delay: f64) -> f64 {
        let n = self.line.len();
        let whole = delay as usize;
        let f = delay - whole as f64;
        let a = self.line[(self.pos + n - whole) % n];
        let b = self.line[(self.pos + n - whole - 1) % n];
        a * (1.0 - f) + b * f
    }
}

impl Fx for Chorus {
    fn process(&mut self, buf: &mut [f32]) {
        let n = self.line.len();
        for o in buf.iter_mut() {
            let dry = if o.is_finite() { *o as f64 } else { 0.0 };
            self.line[self.pos] = dry;
            let phase = self.rate * self.age as f64;
            let wet = 0.5 * (self.tap(self.centre + self.swing * sin_turns(phase)) + self.tap(self.centre + self.swing * sin_turns(phase + 0.25)));
            self.pos = (self.pos + 1) % n;
            self.age += 1;
            if self.period == Some(self.age) {
                self.age = 0;
            }
            *o = (dry * (1.0 - self.mix) + wet * self.mix) as f32;
        }
    }
}

// ---------------------------------------------------------------- drive

/// Soft clipping (for a guitar use `amp`). `amount` 0…1 (default 0.5): up to 36 dB into the
/// clipper, the level taken back so that a sound peaking at −6 dBFS keeps its peak (quieter sounds
/// come out louder: it compresses). At 0 the clipper is still there, at unity gain: clean for
/// quiet sounds, rounding off peaks near full scale. `tone` 0…1
/// (default 0.5): a low-pass after the clipper, from 800 Hz to 16 kHz; `mix` 0…1 (default 1).
pub struct Drive {
    pre: f64,
    post: f64,
    lp: f64,
    coef: f64,
    mix: f64,
}

impl Drive {
    pub fn new(p: &Value, sr: f64) -> Self {
        let pre = db(36.0 * num(p, "amount", 0.5, 0.0, 1.0));
        let cutoff = 800.0 * exp2(num(p, "tone", 0.5, 0.0, 1.0) * 4.321_928_094_887_362); // 800 Hz × 20^tone
        Drive {
            pre,
            // a sound that peaks at −6 dBFS comes out peaking where it went in
            post: 0.5 / tanh_d(0.5 * pre),
            lp: 0.0,
            coef: 1.0 - exp2(-(cutoff / sr) * std::f64::consts::TAU * std::f64::consts::LOG2_E),
            mix: num(p, "mix", 1.0, 0.0, 1.0),
        }
    }
}

impl Fx for Drive {
    fn process(&mut self, buf: &mut [f32]) {
        for o in buf.iter_mut() {
            let dry = if o.is_finite() { *o as f64 } else { 0.0 };
            self.lp += self.coef * (tanh_d(dry * self.pre) * self.post - self.lp);
            *o = (dry * (1.0 - self.mix) + self.lp * self.mix) as f32;
        }
    }
}

// ---------------------------------------------------------------- compressor

/// Turns down what is louder than `thresholdDb` (−60…0, default −18): above it the level rises by
/// 1 dB for every `ratio` dB (1…20, default 4) going in. The level is the peak, followed within
/// `attackMs` (0.1…500, default 10) when it rises and `releaseMs` (1…5000, default 150) when it
/// falls; `makeupDb` (−24…24, default 0) is added afterwards.
pub struct Compressor {
    env: f64,
    attack: f64,
    release: f64,
    threshold: f64,
    slope: f64,
    makeup: f64,
}

impl Compressor {
    pub fn new(p: &Value, sr: f64) -> Self {
        let coef = |ms: f64| 1.0 - exp2(-std::f64::consts::LOG2_E / (ms * 0.001 * sr));
        Compressor {
            env: 0.0,
            attack: coef(num(p, "attackMs", 10.0, 0.1, 500.0)),
            release: coef(num(p, "releaseMs", 150.0, 1.0, 5000.0)),
            threshold: db(num(p, "thresholdDb", -18.0, -60.0, 0.0)),
            slope: 1.0 / num(p, "ratio", 4.0, 1.0, 20.0) - 1.0,
            makeup: db(num(p, "makeupDb", 0.0, -24.0, 24.0)),
        }
    }
}

impl Fx for Compressor {
    fn process(&mut self, buf: &mut [f32]) {
        for o in buf.iter_mut() {
            let x = if o.is_finite() { *o as f64 } else { 0.0 };
            let a = x.abs();
            self.env += (if a > self.env { self.attack } else { self.release }) * (a - self.env);
            let gain = if self.env > self.threshold { exp2(log2_d(self.env / self.threshold) * self.slope) } else { 1.0 };
            *o = (x * gain * self.makeup) as f32;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sine(freq: f64, amp: f64, n: usize) -> Vec<f32> {
        (0..n).map(|i| (amp * sin_turns(freq * i as f64 / 48000.0)) as f32).collect()
    }
    fn rms(x: &[f32]) -> f64 {
        (x.iter().map(|v| (*v as f64).powi(2)).sum::<f64>() / x.len() as f64).sqrt()
    }
    /// Level of one frequency in a buffer (Goertzel-like correlation).
    fn level_at(x: &[f32], freq: f64) -> f64 {
        let (mut s, mut c) = (0.0, 0.0);
        for (i, v) in x.iter().enumerate() {
            let t = freq * i as f64 / 48000.0;
            s += *v as f64 * sin_turns(t);
            c += *v as f64 * sin_turns(t + 0.25);
        }
        (s * s + c * c).sqrt() * 2.0 / x.len() as f64
    }

    #[test]
    fn unknown_and_bypassed_effects_are_not_built() {
        assert!(build(&json!({"type": "phaser"}), 48000.0).is_none());
        for t in FX_TYPES {
            assert!(build(&json!({ "type": t }), 48000.0).is_some(), "{t}");
        }
        assert!(build(&json!({"type": "amp", "bypass": true}), 48000.0).is_none());
        assert!(build(&json!({"type": "amp"}), 48000.0).is_some());
    }

    /// The point of the amplifier: two notes through it make tones that neither note has.
    #[test]
    fn amp_makes_difference_tones_of_a_chord() {
        let n = 48000;
        let (a, b) = (sine(220.0, 0.25, n), sine(330.0, 0.25, n)); // a fifth
        let mut chord: Vec<f32> = a.iter().zip(&b).map(|(x, y)| x + y).collect();
        let before = level_at(&chord[n / 2..], 110.0);
        Amp::new(&json!({"gain": 0.8, "cabinet": "none"}), 48000.0).process(&mut chord);
        let after = level_at(&chord[n / 2..], 110.0); // 330 − 220
        assert!(before < 1e-4, "{before}");
        assert!(after > 0.01, "difference tone at 110 Hz: {after}");
        assert!(chord.iter().all(|v| v.is_finite() && v.abs() < 4.0));
    }

    /// Driven hard, a quiet note and a loud one come out nearly as loud: the amp compresses.
    #[test]
    fn amp_compresses_when_driven() {
        let run = |amp: f64| {
            let mut x = sine(196.0, amp, 24000);
            Amp::new(&json!({"gain": 0.9}), 48000.0).process(&mut x);
            rms(&x[12000..])
        };
        let (quiet, loud) = (run(0.05), run(0.5));
        assert!(loud / quiet < 2.5, "20 dB in, {:.1} dB out", 20.0 * (loud / quiet).log10());
    }

    /// The cabinet takes the top off: clipping a low note makes harmonics far up, a speaker does not pass them.
    #[test]
    fn cabinet_removes_the_fizz() {
        let run = |cab: &str| {
            let mut x = sine(110.0, 0.4, 48000);
            Amp::new(&json!({"gain": 0.9, "cabinet": cab}), 48000.0).process(&mut x);
            level_at(&x[24000..], 110.0 * 81.0) / level_at(&x[24000..], 110.0 * 3.0) // 8910 Hz against 330 Hz
        };
        assert!(run("stack") < run("none") * 0.2, "stack {} none {}", run("stack"), run("none"));
    }

    #[test]
    fn reverb_rings_after_the_sound_stops_and_dies_away() {
        let mut x = sine(440.0, 0.5, 4800);
        x.extend(vec![0.0; 48000 * 3]);
        Reverb::new(&json!({"decaySec": 1.0, "mix": 0.5}), 48000.0).process(&mut x);
        let soon = rms(&x[9600..14400]);
        let late = rms(&x[48000 * 2 + 4800..48000 * 2 + 9600]);
        assert!(soon > 1e-4, "{soon}");
        assert!(late < soon * 0.02, "soon {soon} late {late}");
    }

    #[test]
    fn deterministic() {
        let run = || {
            let mut x = sine(147.0, 0.3, 9600);
            build(&json!({"type": "amp", "params": {"gain": 0.7}}), 48000.0).unwrap().process(&mut x);
            build(&json!({"type": "reverb", "params": {}}), 48000.0).unwrap().process(&mut x);
            x
        };
        assert_eq!(run(), run());
    }
    #[test]
    fn eq_moves_each_band_by_its_gain() {
        let gain_at = |params: Value, freq: f64| {
            let mut x = sine(freq, 0.2, 48000);
            Eq::new(&params, 48000.0).process(&mut x);
            20.0 * (level_at(&x[24000..], freq) / 0.2).log10()
        };
        assert!((gain_at(json!({"lowGainDb": 9.0}), 50.0) - 9.0).abs() < 1.0);
        assert!(gain_at(json!({"lowGainDb": 9.0}), 6000.0).abs() < 0.5);
        assert!((gain_at(json!({"midGainDb": -12.0, "midFreqHz": 800.0}), 800.0) + 12.0).abs() < 0.5);
        assert!(gain_at(json!({"midGainDb": -12.0, "midFreqHz": 800.0}), 8000.0).abs() < 1.0);
        assert!((gain_at(json!({"highGainDb": -9.0}), 12000.0) + 9.0).abs() < 1.0);
        assert!(gain_at(json!({}), 1000.0).abs() < 1e-6, "flat when nothing is set");
    }

    #[test]
    fn filter_modes_pass_their_side() {
        let gain_at = |mode: &str, freq: f64| {
            let mut x = sine(freq, 0.2, 48000);
            Filter::new(&json!({"mode": mode, "cutoffHz": 1000.0, "resonance": 0.3}), 48000.0).process(&mut x);
            20.0 * (level_at(&x[24000..], freq) / 0.2).log10()
        };
        assert!(gain_at("lp", 100.0).abs() < 1.0 && gain_at("lp", 8000.0) < -30.0);
        assert!(gain_at("hp", 8000.0).abs() < 1.0 && gain_at("hp", 100.0) < -30.0);
        assert!(gain_at("bp", 1000.0) > gain_at("bp", 100.0) + 12.0 && gain_at("bp", 1000.0) > gain_at("bp", 8000.0) + 12.0);
    }

    #[test]
    fn delay_echoes_at_its_time_and_each_echo_is_quieter() {
        let mut x = vec![0f32; 48000];
        x[0] = 1.0;
        // half a beat at 100 bpm: 300 ms = 14400 samples
        build_in(&json!({"type": "delay", "params": {"timeBeats": 0.5, "feedback": 0.5, "mix": 0.5}}), 48000.0, Context { bpm: 100.0, loop_samples: None }).unwrap().process(&mut x);
        assert_eq!(x[0], 0.5);
        assert_eq!(x[14400], 0.5);
        assert_eq!(x[28800], 0.25);
        assert_eq!(x[43200], 0.125);
        assert!(x.iter().enumerate().all(|(i, v)| i % 14400 == 0 || *v == 0.0));
        let mut y = vec![0f32; 4800];
        y[0] = 1.0;
        Delay::new(&json!({"timeMs": 50.0, "mix": 1.0}), 48000.0, 120.0).process(&mut y);
        assert_eq!((y[0], y[2400]), (0.0, 1.0));
    }

    #[test]
    fn chorus_detunes_a_steady_tone() {
        let n = 96000;
        let mut x = sine(1000.0, 0.3, n);
        let dry = rms(&x[n / 2..]);
        Chorus::new(&json!({"rateHz": 1.0, "depth": 1.0, "mix": 0.5}), 48000.0, None).process(&mut x);
        // The copies drift against the tone, so its level now rises and falls with the sweep.
        let levels: Vec<f64> = x[n / 2..].chunks(2400).map(rms).collect();
        let (lo, hi) = levels.iter().fold((f64::MAX, 0f64), |(lo, hi), v| (lo.min(*v), hi.max(*v)));
        assert!(hi / lo > 1.3 && hi < dry, "level {lo}…{hi} (dry {dry})");
        let mut flat = sine(1000.0, 0.3, 4800);
        Chorus::new(&json!({"mix": 0.0}), 48000.0, None).process(&mut flat);
        assert_eq!(flat, sine(1000.0, 0.3, 4800));
    }

    /// In a loop the sweep comes round with the loop: fed the same round again and again, the
    /// chorus puts out the same round again and again.
    #[test]
    fn chorus_in_a_loop_repeats_with_the_loop() {
        let round = 30_000usize; // 0.625 s: 0.8 Hz would be half a sweep per round
        let one = sine(1000.0, 0.3, round); // 1000 Hz × 0.625 s is a whole number of cycles
        let rounds = |period: Option<u64>| {
            let mut x: Vec<f32> = (0..4).flat_map(|_| one.iter().copied()).collect();
            Chorus::new(&json!({"rateHz": 0.8, "depth": 1.0, "mix": 0.5}), 48000.0, period).process(&mut x);
            x
        };
        let x = rounds(Some(round as u64));
        let apart = |x: &[f32]| x[2 * round..3 * round].iter().zip(&x[3 * round..]).fold(0f32, |m, (a, b)| m.max((a - b).abs()));
        assert!(apart(&x) < 1e-6, "{}", apart(&x));
        assert!(apart(&rounds(None)) > 0.05, "free-running it does not repeat");
    }

    #[test]
    fn drive_adds_harmonics_and_tone_takes_the_top_off() {
        let run = |params: Value, freq: f64| {
            let mut x = sine(220.0, 0.5, 48000);
            Drive::new(&params, 48000.0).process(&mut x);
            level_at(&x[24000..], freq)
        };
        // at amount 0 it is the clipper alone at unity gain: about 2 % of third harmonic at −6 dBFS
        let (clean, driven) = (run(json!({"amount": 0.0}), 660.0), run(json!({"amount": 0.8}), 660.0));
        assert!(clean < 0.015 && driven > clean * 3.0, "third harmonic: {clean} at 0, {driven} at 0.8");
        let (dark, bright) = (run(json!({"amount": 0.8, "tone": 0.0}), 220.0 * 31.0), run(json!({"amount": 0.8, "tone": 1.0}), 220.0 * 31.0));
        assert!(dark < bright * 0.3, "dark {dark} bright {bright}");
        assert_eq!(run(json!({"amount": 0.8, "mix": 0.0}), 660.0), run(json!({"amount": 0.2, "mix": 0.0}), 660.0));
    }

    #[test]
    fn compressor_follows_its_ratio_above_the_threshold() {
        let out_db = |in_db: f64, params: Value| {
            let mut x = sine(440.0, 10f64.powf(in_db / 20.0), 48000);
            Compressor::new(&params, 48000.0).process(&mut x);
            20.0 * x[36000..].iter().fold(0f64, |a, v| a.max(v.abs() as f64)).log10()
        };
        let p = json!({"thresholdDb": -20.0, "ratio": 4.0, "attackMs": 1.0, "releaseMs": 500.0});
        assert!((out_db(-30.0, p.clone()) + 30.0).abs() < 0.1, "below the threshold nothing changes");
        // 16 dB over the threshold comes out about 4 dB over it
        let hot = out_db(-4.0, p.clone());
        assert!((hot + 16.0).abs() < 1.0, "{hot}");
        let made_up = out_db(-4.0, json!({"thresholdDb": -20.0, "ratio": 4.0, "attackMs": 1.0, "releaseMs": 500.0, "makeupDb": 6.0}));
        assert!((made_up - hot - 6.0).abs() < 0.01);
        assert!((out_db(-4.0, json!({"thresholdDb": -20.0, "ratio": 1.0})) + 4.0).abs() < 0.01, "ratio 1 is no compression");
    }

    #[test]
    fn new_effects_are_deterministic_and_finite() {
        let run = || {
            let mut x = sine(147.0, 0.6, 24000);
            for t in ["eq", "filter", "delay", "chorus", "drive", "compressor"] {
                build(&json!({ "type": t }), 48000.0).unwrap().process(&mut x);
            }
            x
        };
        let a = run();
        assert!(a.iter().all(|v| v.is_finite() && v.abs() < 4.0));
        assert_eq!(a, run());
    }
}
