//! Two-oscillator subtractive synth voice, matching the browser version's presets.

use crate::dsp::{q_from_db, target_coef, Osc, Svf, Wave};
use crate::project::SynthParams;

pub struct Voice {
    pub wait: usize,
    pub note: i32,
    pub live: bool,
    o1: Osc,
    o2: Osc,
    f1: f32,
    f2: f32,
    g1: f32,
    g2: f32,
    flt: Svf,
    q: f32,
    sr: f32,
    // envelope state
    amp: f32,
    cut: f32,
    t: usize,
    rel_at: Option<usize>,
    end_at: Option<usize>,
    p: P,
    pk: f32,
}

#[derive(Clone, Copy)]
struct P {
    cut: f32,
    peak: f32,
    sus_cut: f32,
    a: f32,
    d: f32,
    s: f32,
    r: f32,
}

impl Voice {
    pub fn new(p: &SynthParams, midi: f32, vel: f32, sr: f32, wait: usize, live: bool) -> Self {
        let f = 440.0 * 2f32.powf((midi + 12.0 * p.oct as f32 - 69.0) / 12.0);
        let f2 = f * 2f32.powf(p.o2 as f32 / 12.0) * 2f32.powf(p.det as f32 / 1200.0);
        let cut = p.cut as f32;
        let peak = (cut + p.env as f32 * 8000.0).min(18000.0);
        let s = p.s as f32;
        let mut o2 = Osc::new(Wave::parse(&p.w2));
        o2.phase = 0.25;
        Voice {
            wait,
            note: midi as i32,
            live,
            o1: Osc::new(Wave::parse(&p.w1)),
            o2,
            f1: f,
            f2,
            g1: 1.0 - p.mix as f32 * 0.5,
            g2: p.mix as f32,
            flt: Svf::default(),
            q: q_from_db(p.res as f32),
            sr,
            amp: 0.0,
            cut,
            t: 0,
            rel_at: None,
            end_at: None,
            p: P { cut, peak, sus_cut: cut + (peak - cut) * s, a: p.a as f32, d: p.d as f32, s, r: p.r as f32 },
            pk: vel * 0.32 * p.vol as f32,
        }
    }

    /// Release `after` samples from now (counting from the voice's own start).
    pub fn release_at(&mut self, sample: usize) {
        let at = sample.max(self.t + 1);
        self.rel_at = Some(at);
        self.end_at = Some(at + ((self.p.r * 1.6 + 0.06) * self.sr) as usize);
    }
    pub fn release_now(&mut self) {
        let t = self.t;
        self.release_at(t);
        self.live = false;
    }
    pub fn done(&self) -> bool {
        matches!(self.end_at, Some(e) if self.t >= e)
    }

    pub fn render(&mut self, out: &mut [f32]) {
        let sr = self.sr;
        let p = self.p;
        let a_end = (p.a * sr) as usize;
        let c_att = target_coef(p.a / 3.0 + 0.001, sr);
        let c_dec = target_coef(p.d / 3.0 + 0.001, sr);
        let c_rel = target_coef(p.r / 4.0 + 0.002, sr);
        for o in out.iter_mut() {
            if self.wait > 0 {
                self.wait -= 1;
                continue;
            }
            if self.done() {
                break;
            }
            let releasing = matches!(self.rel_at, Some(r) if self.t >= r);
            let (at, ct, c) = if releasing {
                (0.0, p.cut, c_rel)
            } else if self.t < a_end {
                (self.pk, p.peak, c_att)
            } else {
                (self.pk * p.s, p.sus_cut, c_dec)
            };
            self.amp += (at - self.amp) * c;
            self.cut += (ct - self.cut) * c;
            let x = self.o1.next(self.f1, sr) * self.g1 + self.o2.next(self.f2, sr) * self.g2;
            let (lp, _, _) = self.flt.run(0, x, self.cut, self.q, sr);
            *o += lp * self.amp;
            self.t += 1;
        }
    }
}
