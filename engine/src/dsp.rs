//! Small DSP building blocks. Filter maths follows the RBJ cookbook, which is also
//! what browsers use for Web Audio's BiquadFilterNode, so sounds match the web version.

use std::f32::consts::PI;

pub fn db_to_lin(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

/// Web Audio gives low/high-pass Q in dB; everything else uses a plain Q.
pub fn q_from_db(q_db: f32) -> f32 {
    10f32.powf(q_db / 20.0).max(0.05)
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum FilterType {
    LowPass,
    HighPass,
    BandPass,
    Peaking,
    LowShelf,
    HighShelf,
}

#[derive(Clone, Copy, Default, Debug)]
struct Coefs {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
}

/// Biquad filter. `q` is linear; `gain` is in dB (peaking and shelves only).
#[derive(Clone, Debug)]
pub struct Biquad {
    pub kind: FilterType,
    c: Coefs,
    z: [[f32; 2]; 2],
    sr: f32,
    last: (f32, f32, f32),
}

impl Biquad {
    pub fn new(kind: FilterType, sr: f32, freq: f32, q: f32, gain: f32) -> Self {
        let mut b = Biquad { kind, c: Coefs::default(), z: [[0.0; 2]; 2], sr, last: (-1.0, -1.0, -999.0) };
        b.set(freq, q, gain);
        b
    }

    pub fn set(&mut self, freq: f32, q: f32, gain: f32) {
        if self.last == (freq, q, gain) {
            return;
        }
        self.last = (freq, q, gain);
        let f = freq.clamp(10.0, self.sr * 0.49);
        let w = 2.0 * PI * f / self.sr;
        let (sn, cs) = w.sin_cos();
        let q = q.max(0.0001);
        let alpha = sn / (2.0 * q);
        let a = 10f32.powf(gain / 40.0);
        let (b0, b1, b2, a0, a1, a2) = match self.kind {
            FilterType::LowPass => ((1.0 - cs) / 2.0, 1.0 - cs, (1.0 - cs) / 2.0, 1.0 + alpha, -2.0 * cs, 1.0 - alpha),
            FilterType::HighPass => ((1.0 + cs) / 2.0, -(1.0 + cs), (1.0 + cs) / 2.0, 1.0 + alpha, -2.0 * cs, 1.0 - alpha),
            FilterType::BandPass => (alpha, 0.0, -alpha, 1.0 + alpha, -2.0 * cs, 1.0 - alpha),
            FilterType::Peaking => (1.0 + alpha * a, -2.0 * cs, 1.0 - alpha * a, 1.0 + alpha / a, -2.0 * cs, 1.0 - alpha / a),
            FilterType::LowShelf | FilterType::HighShelf => {
                // shelf slope S = 1, as in Web Audio
                let al = sn / 2.0 * (2.0f32).sqrt();
                let sa = 2.0 * a.sqrt() * al;
                if self.kind == FilterType::LowShelf {
                    (
                        a * ((a + 1.0) - (a - 1.0) * cs + sa),
                        2.0 * a * ((a - 1.0) - (a + 1.0) * cs),
                        a * ((a + 1.0) - (a - 1.0) * cs - sa),
                        (a + 1.0) + (a - 1.0) * cs + sa,
                        -2.0 * ((a - 1.0) + (a + 1.0) * cs),
                        (a + 1.0) + (a - 1.0) * cs - sa,
                    )
                } else {
                    (
                        a * ((a + 1.0) + (a - 1.0) * cs + sa),
                        -2.0 * a * ((a - 1.0) + (a + 1.0) * cs),
                        a * ((a + 1.0) + (a - 1.0) * cs - sa),
                        (a + 1.0) - (a - 1.0) * cs + sa,
                        2.0 * ((a - 1.0) - (a + 1.0) * cs),
                        (a + 1.0) - (a - 1.0) * cs - sa,
                    )
                }
            }
        };
        self.c = Coefs { b0: b0 / a0, b1: b1 / a0, b2: b2 / a0, a1: a1 / a0, a2: a2 / a0 };
    }

    #[inline]
    pub fn run(&mut self, ch: usize, x: f32) -> f32 {
        let c = &self.c;
        let z = &mut self.z[ch];
        let y = c.b0 * x + z[0];
        z[0] = c.b1 * x - c.a1 * y + z[1];
        z[1] = c.b2 * x - c.a2 * y;
        if !y.is_finite() {
            *z = [0.0; 2];
            return 0.0;
        }
        y
    }
}

/// Zero-delay-feedback state-variable filter: cheap to sweep every sample.
#[derive(Clone, Default)]
pub struct Svf {
    ic1: [f32; 2],
    ic2: [f32; 2],
}

impl Svf {
    /// Returns (low, band, high).
    #[inline]
    pub fn run(&mut self, ch: usize, x: f32, freq: f32, q: f32, sr: f32) -> (f32, f32, f32) {
        let g = (PI * (freq.clamp(20.0, sr * 0.45)) / sr).tan();
        let k = 1.0 / q.max(0.05);
        let a1 = 1.0 / (1.0 + g * (g + k));
        let a2 = g * a1;
        let a3 = g * a2;
        let v3 = x - self.ic2[ch];
        let v1 = a1 * self.ic1[ch] + a2 * v3;
        let v2 = self.ic2[ch] + a2 * self.ic1[ch] + a3 * v3;
        self.ic1[ch] = 2.0 * v1 - self.ic1[ch];
        self.ic2[ch] = 2.0 * v2 - self.ic2[ch];
        if !v2.is_finite() {
            *self = Svf::default();
            return (0.0, 0.0, 0.0);
        }
        (v2, v1, x - k * v1 - v2)
    }
}

/// Fractional delay line.
#[derive(Clone)]
pub struct Delay {
    buf: Vec<f32>,
    pos: usize,
}

impl Delay {
    pub fn new(max_samples: usize) -> Self {
        Delay { buf: vec![0.0; max_samples.max(4) + 2], pos: 0 }
    }
    #[inline]
    pub fn push(&mut self, x: f32) {
        self.pos = (self.pos + 1) % self.buf.len();
        self.buf[self.pos] = x;
    }
    /// Read `d` samples back (0 = the sample just pushed).
    #[inline]
    pub fn read(&self, d: f32) -> f32 {
        let n = self.buf.len();
        let d = d.clamp(0.0, (n - 2) as f32);
        let i = d.floor() as usize;
        let fr = d - i as f32;
        let a = self.buf[(self.pos + n - i) % n];
        let b = self.buf[(self.pos + n - i - 1) % n];
        a + (b - a) * fr
    }
}

/// Fast white noise.
#[derive(Clone)]
pub struct Noise(u32);
impl Noise {
    pub fn new(seed: u32) -> Self {
        Noise(seed | 1)
    }
    #[inline]
    pub fn next(&mut self) -> f32 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.0 = x;
        (x as f32 / u32::MAX as f32) * 2.0 - 1.0
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Wave {
    Sine,
    Saw,
    Square,
    Triangle,
}

impl Wave {
    pub fn parse(s: &str) -> Wave {
        match s {
            "sawtooth" => Wave::Saw,
            "square" => Wave::Square,
            "triangle" => Wave::Triangle,
            _ => Wave::Sine,
        }
    }
}

#[inline]
fn poly_blep(t: f32, dt: f32) -> f32 {
    if t < dt {
        let t = t / dt;
        t + t - t * t - 1.0
    } else if t > 1.0 - dt {
        let t = (t - 1.0) / dt;
        t * t + t + t + 1.0
    } else {
        0.0
    }
}

/// Band-limited oscillator (PolyBLEP).
#[derive(Clone)]
pub struct Osc {
    pub wave: Wave,
    pub phase: f32,
    tri: f32,
}

impl Osc {
    pub fn new(wave: Wave) -> Self {
        Osc { wave, phase: 0.0, tri: 0.0 }
    }
    #[inline]
    pub fn next(&mut self, freq: f32, sr: f32) -> f32 {
        let dt = (freq / sr).clamp(0.0, 0.5);
        let t = self.phase;
        let out = match self.wave {
            Wave::Sine => (2.0 * PI * t).sin(),
            Wave::Saw => (2.0 * t - 1.0) - poly_blep(t, dt),
            Wave::Square | Wave::Triangle => {
                let mut sq = if t < 0.5 { 1.0 } else { -1.0 };
                sq += poly_blep(t, dt);
                sq -= poly_blep((t + 0.5) % 1.0, dt);
                if self.wave == Wave::Square {
                    sq
                } else {
                    // leaky-integrated square -> triangle
                    self.tri = dt * 4.0 * sq + (1.0 - dt * 0.05) * self.tri;
                    self.tri
                }
            }
        };
        self.phase += dt;
        if self.phase >= 1.0 {
            self.phase -= 1.0;
        }
        out
    }
}

/// One-pole smoother for gains that change while audio runs.
#[derive(Clone, Copy)]
pub struct Smooth {
    pub v: f32,
    k: f32,
}
impl Smooth {
    pub fn new(v: f32, sr: f32, ms: f32) -> Self {
        Smooth { v, k: 1.0 - (-1.0 / (sr * ms / 1000.0)).exp() }
    }
    #[inline]
    pub fn next(&mut self, target: f32) -> f32 {
        self.v += (target - self.v) * self.k;
        self.v
    }
}

/// Exponential approach coefficient for Web Audio style setTargetAtTime.
#[inline]
pub fn target_coef(tau_s: f32, sr: f32) -> f32 {
    1.0 - (-1.0 / (tau_s.max(1e-5) * sr)).exp()
}

/// Feed-forward compressor modelled loosely on Web Audio's DynamicsCompressorNode.
#[derive(Clone)]
pub struct Compressor {
    sr: f32,
    pub threshold: f32,
    pub ratio: f32,
    pub knee: f32,
    pub attack: f32,
    pub release: f32,
    pub makeup_db: f32,
    pub auto_makeup: bool,
    env_db: f32,
}

impl Compressor {
    pub fn new(sr: f32) -> Self {
        Compressor { sr, threshold: -24.0, ratio: 4.0, knee: 6.0, attack: 0.003, release: 0.25, makeup_db: 0.0, auto_makeup: true, env_db: 0.0 }
    }
    fn curve(&self, x_db: f32) -> f32 {
        // gain reduction (positive dB) for a given input level
        let t = self.threshold;
        let k = self.knee.max(0.0);
        let over = x_db - t;
        let out = if 2.0 * over < -k {
            x_db
        } else if k > 0.0 && 2.0 * over.abs() <= k {
            x_db + (1.0 / self.ratio - 1.0) * (over + k / 2.0).powi(2) / (2.0 * k)
        } else {
            t + over / self.ratio
        };
        x_db - out
    }
    #[inline]
    pub fn run(&mut self, l: f32, r: f32) -> (f32, f32) {
        let lvl = l.abs().max(r.abs()).max(1e-6);
        let x_db = 20.0 * lvl.log10();
        let gr = self.curve(x_db);
        let coef = if gr > self.env_db { target_coef(self.attack, self.sr) } else { target_coef(self.release, self.sr) };
        self.env_db += (gr - self.env_db) * coef;
        let mut g_db = -self.env_db + self.makeup_db;
        if self.auto_makeup {
            // Web Audio adds this automatically: (1/fullRangeGain)^0.6
            g_db += 0.6 * self.curve(0.0);
        }
        let g = db_to_lin(g_db);
        (l * g, r * g)
    }
}

/// Classic Schroeder/Moorer reverb (Freeverb layout), stereo.
pub struct Reverb {
    combs: Vec<(Delay, usize, f32)>, // delay, length, filter state
    alls: Vec<(Delay, usize)>,
    pub feedback: f32,
    pub damp: f32,
}

impl Reverb {
    pub fn new(sr: f32) -> Self {
        let scale = sr / 44100.0;
        let cl = [1116, 1188, 1277, 1356, 1422, 1491, 1557, 1617];
        let al = [556, 441, 341, 225];
        let mut combs = Vec::new();
        let mut alls = Vec::new();
        for ch in 0..2 {
            let spread = if ch == 1 { 23 } else { 0 };
            for &c in &cl {
                let n = ((c + spread) as f32 * scale) as usize;
                combs.push((Delay::new(n + 2), n, 0.0));
            }
            for &a in &al {
                let n = ((a + spread) as f32 * scale) as usize;
                alls.push((Delay::new(n + 2), n));
            }
        }
        Reverb { combs, alls, feedback: 0.84, damp: 0.2 }
    }
    pub fn run(&mut self, l: f32, r: f32) -> (f32, f32) {
        let inp = [(l + r) * 0.015, (l + r) * 0.015];
        let mut out = [0.0f32; 2];
        for ch in 0..2 {
            let mut acc = 0.0;
            for c in &mut self.combs[ch * 8..ch * 8 + 8] {
                let y = c.0.read(c.1 as f32 - 1.0);
                c.2 = y * (1.0 - self.damp) + c.2 * self.damp;
                c.0.push(inp[ch] + c.2 * self.feedback);
                acc += y;
            }
            for a in &mut self.alls[ch * 4..ch * 4 + 4] {
                let b = a.0.read(a.1 as f32 - 1.0);
                a.0.push(acc + b * 0.5);
                acc = b - acc;
            }
            out[ch] = acc;
        }
        (out[0], out[1])
    }
}
