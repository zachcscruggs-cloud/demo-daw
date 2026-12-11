//! Synthesised drum kit: the same recipes as the browser version.

use crate::dsp::{Biquad, FilterType as F, Noise, Osc, Wave};

#[derive(Clone)]
enum Src {
    Osc { osc: Osc, f0: f32, f1: f32, sweep: f32 },
    Noise(Noise),
}

#[derive(Clone)]
enum Env {
    /// linear 1 ms rise to `peak`, exponential fall to 0.001 at `dec`
    Std { peak: f32, att: f32, dec: f32 },
    Clap,
}

#[derive(Clone)]
struct Part {
    src: Src,
    filters: Vec<Biquad>,
    env: Env,
    end: f32,
}

pub struct DrumHit {
    pub wait: usize,
    t: usize,
    parts: Vec<Part>,
    gain: f32,
    sr: f32,
    end: usize,
}

fn std_env(peak: f32, att: f32, dec: f32, t: f32) -> f32 {
    if t < att {
        peak * t / att
    } else if t < dec {
        let p = (t - att) / (dec - att);
        peak * (0.001 / peak).powf(p)
    } else {
        0.0
    }
}

fn exp_ramp(v0: f32, v1: f32, t: f32, len: f32) -> f32 {
    v0 * (v1 / v0).powf((t / len).clamp(0.0, 1.0))
}

fn clap_env(t: f32) -> f32 {
    for d in [0.0, 0.011, 0.022] {
        if t >= d && t < d + 0.011 {
            return exp_ramp(0.9, 0.08, t - d, 0.009);
        }
    }
    if t >= 0.031 && t < 0.2 {
        return exp_ramp(0.8, 0.001, t - 0.031, 0.169);
    }
    0.0
}

impl DrumHit {
    /// `row` is the drum index (kick, snare, clap, closed hat, open hat, low tom, high tom, rim).
    pub fn new(row: usize, kit: &str, vel: f32, level: f32, sr: f32, seed: u32, wait: usize) -> Self {
        let k8 = kit == "808";
        let osc = |w: Wave, f0: f32, f1: f32, sweep: f32| Src::Osc { osc: Osc::new(w), f0, f1, sweep };
        let nz = || Src::Noise(Noise::new(seed.wrapping_mul(2654435761).wrapping_add(row as u32 * 7919)));
        let bq = |k: F, f: f32, q: f32, g: f32| Biquad::new(k, sr, f, q, g);
        let hpq = crate::dsp::q_from_db(1.0);
        let std = |peak: f32, dec: f32| Env::Std { peak, att: 0.001, dec };
        let part = |src: Src, filters: Vec<Biquad>, env: Env, end: f32| Part { src, filters, env, end };
        let mut parts = Vec::new();
        match row {
            0 => {
                let d = if k8 { 1.1 } else { 0.42 };
                parts.push(part(osc(Wave::Sine, if k8 { 125.0 } else { 165.0 }, if k8 { 43.0 } else { 50.0 }, if k8 { 0.12 } else { 0.07 }), vec![], std(1.2, d), d + 0.05));
                if !k8 {
                    parts.push(part(nz(), vec![bq(F::HighPass, 2500.0, hpq, 0.0)], std(0.25, 0.015), 0.07));
                }
            }
            1 => {
                parts.push(part(nz(), vec![bq(F::HighPass, if k8 { 1800.0 } else { 1100.0 }, hpq, 0.0)], std(if k8 { 0.5 } else { 0.7 }, if k8 { 0.2 } else { 0.22 }), 0.3));
                let f = if k8 { 238.0 } else { 190.0 };
                parts.push(part(osc(Wave::Triangle, f, f, 0.0), vec![], std(0.5, 0.11), 0.17));
                if k8 {
                    parts.push(part(osc(Wave::Triangle, 476.0, 476.0, 0.0), vec![], std(0.3, 0.08), 0.15));
                }
            }
            2 => parts.push(part(nz(), vec![bq(F::BandPass, 1150.0, 0.9, 0.0)], Env::Clap, 0.27)),
            3 | 4 => {
                let d = if row == 3 { 0.05 } else { 0.35 };
                parts.push(part(nz(), vec![bq(F::HighPass, 7000.0, hpq, 0.0), bq(F::Peaking, 10000.0, 1.0, 6.0)], std(0.45, d), d + 0.05));
                if k8 {
                    for fr in [263.0, 400.0, 421.0, 474.0, 587.0, 845.0] {
                        parts.push(part(osc(Wave::Square, fr * 2.0, fr * 2.0, 0.0), vec![bq(F::HighPass, 7000.0, hpq, 0.0)], std(0.06, d), d + 0.05));
                    }
                }
            }
            5 | 6 => {
                let b = if row == 5 { 105.0 } else { 165.0 };
                parts.push(part(osc(Wave::Sine, b * 1.6, b, 0.08), vec![], std(0.9, 0.38), 0.45));
            }
            _ => {
                let (f, q) = if k8 { (800.0, 3.0) } else { (1800.0, 6.0) };
                let filt = bq(F::BandPass, f, q, 0.0);
                let d = if k8 { 0.3 } else { 0.04 };
                // two oscillators share one filter in the browser version; sum them first
                parts.push(part(osc(Wave::Square, if k8 { 800.0 } else { 1700.0 }, if k8 { 800.0 } else { 1700.0 }, 0.0), vec![filt.clone()], std(0.6, d), d + 0.05));
                if k8 {
                    parts.push(part(osc(Wave::Square, 540.0, 540.0, 0.0), vec![filt], std(0.6, d), d + 0.05));
                }
            }
        }
        let end = parts.iter().map(|p| p.end).fold(0.0, f32::max);
        DrumHit { wait, t: 0, parts, gain: vel * level * 1.1, sr, end: (end * sr) as usize }
    }

    pub fn done(&self) -> bool {
        self.t >= self.end
    }

    /// Adds into `out` (mono).
    pub fn render(&mut self, out: &mut [f32]) {
        for o in out.iter_mut() {
            if self.wait > 0 {
                self.wait -= 1;
                continue;
            }
            if self.t >= self.end {
                break;
            }
            let ts = self.t as f32 / self.sr;
            let mut acc = 0.0;
            for p in &mut self.parts {
                if ts >= p.end {
                    continue;
                }
                let mut x = match &mut p.src {
                    Src::Noise(n) => n.next(),
                    Src::Osc { osc, f0, f1, sweep } => {
                        let f = if *sweep > 0.0 { exp_ramp(*f0, *f1, ts, *sweep) } else { *f0 };
                        osc.next(f, self.sr)
                    }
                };
                for f in &mut p.filters {
                    x = f.run(0, x);
                }
                let e = match p.env {
                    Env::Std { peak, att, dec } => std_env(peak, att, dec, ts),
                    Env::Clap => clap_env(ts),
                };
                acc += x * e;
            }
            *o += acc * self.gain;
            self.t += 1;
        }
    }
}

/// Metronome click.
pub struct Click {
    pub wait: usize,
    t: usize,
    osc: Osc,
    f: f32,
    sr: f32,
}

impl Click {
    pub fn new(accent: bool, sr: f32, wait: usize) -> Self {
        Click { wait, t: 0, osc: Osc::new(Wave::Square), f: if accent { 1600.0 } else { 1050.0 }, sr }
    }
    pub fn done(&self) -> bool {
        self.t as f32 > 0.06 * self.sr
    }
    pub fn render(&mut self, out: &mut [f32]) {
        for o in out.iter_mut() {
            if self.wait > 0 {
                self.wait -= 1;
                continue;
            }
            let ts = self.t as f32 / self.sr;
            if ts > 0.06 {
                break;
            }
            *o += self.osc.next(self.f, self.sr) * std_env(0.25, 0.001, 0.05, ts);
            self.t += 1;
        }
    }
}
