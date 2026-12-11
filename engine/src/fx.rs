//! Track effects. Parameter names and ranges match the screen's effect cards.

use crate::dsp::*;
use crate::project::FxDef;
use std::collections::HashMap;

const DSYNC: [f32; 6] = [1.0, 0.5, 0.75, 0.25, 1.5, 2.0];

pub struct Fx {
    pub id: String,
    pub kind: String,
    sr: f32,
    p: HashMap<String, f64>,
    bpm: f64,
    st: State,
}

enum State {
    Eq { l: Biquad, m: Biquad, h: Biquad },
    Comp(Compressor),
    Amp { hp: Biquad, mid: Biquad, tone: Biquad, cab: Biquad },
    Chorus { d: [Delay; 2], ph: [f32; 2] },
    Delay { d: [Delay; 2], lp: Biquad },
    Reverb { rv: Box<Reverb>, pre: [Delay; 2], lp: Biquad },
    Filter { svf: Svf, ph: f32 },
    Trem { ph: f32 },
    Lofi { lp: Biquad },
    Width { d: Delay },
    None,
}

impl Fx {
    pub fn new(def: &FxDef, sr: f32, bpm: f64) -> Fx {
        let bq = |k: FilterType, f: f32, q: f32| Biquad::new(k, sr, f, q, 0.0);
        let st = match def.kind.as_str() {
            "eq" => State::Eq { l: bq(FilterType::LowShelf, 220.0, 1.0), m: bq(FilterType::Peaking, 1000.0, 0.9), h: bq(FilterType::HighShelf, 4500.0, 1.0) },
            "comp" => State::Comp(Compressor::new(sr)),
            "amp" => State::Amp {
                hp: bq(FilterType::HighPass, 90.0, q_from_db(1.0)),
                mid: bq(FilterType::Peaking, 800.0, 1.0),
                tone: bq(FilterType::LowPass, 4000.0, q_from_db(0.7)),
                cab: bq(FilterType::LowPass, 5500.0, q_from_db(0.9)),
            },
            "chorus" => State::Chorus { d: [Delay::new((0.1 * sr) as usize), Delay::new((0.1 * sr) as usize)], ph: [0.0, 0.3] },
            "delay" => State::Delay { d: [Delay::new((5.0 * sr) as usize), Delay::new((5.0 * sr) as usize)], lp: bq(FilterType::LowPass, 4000.0, q_from_db(1.0)) },
            "reverb" => State::Reverb {
                rv: Box::new(Reverb::new(sr)),
                pre: [Delay::new((0.02 * sr) as usize), Delay::new((0.02 * sr) as usize)],
                lp: bq(FilterType::LowPass, 6000.0, q_from_db(1.0)),
            },
            "filter" => State::Filter { svf: Svf::default(), ph: 0.0 },
            "trem" => State::Trem { ph: 0.0 },
            "lofi" => State::Lofi { lp: bq(FilterType::LowPass, 4000.0, q_from_db(1.0)) },
            "width" => State::Width { d: Delay::new((0.05 * sr) as usize) },
            _ => State::None,
        };
        Fx { id: def.id.clone(), kind: def.kind.clone(), sr, p: def.params.clone(), bpm, st }
    }

    pub fn set(&mut self, params: &HashMap<String, f64>, bpm: f64) {
        self.p = params.clone();
        self.bpm = bpm;
    }

    fn g(&self, k: &str, d: f64) -> f32 {
        self.p.get(k).copied().unwrap_or(d) as f32
    }

    pub fn process(&mut self, l: &mut [f32], r: &mut [f32]) {
        let sr = self.sr;
        let n = l.len();
        match self.kind.as_str() {
            "eq" => {
                let (lo, mi, fr, hi) = (self.g("low", 0.0), self.g("mid", 0.0), self.g("freq", 1000.0), self.g("high", 0.0));
                if let State::Eq { l: a, m, h } = &mut self.st {
                    a.set(220.0, 1.0, lo);
                    m.set(fr, 0.9, mi);
                    h.set(4500.0, 1.0, hi);
                    for i in 0..n {
                        for (ch, s) in [(0, &mut l[i]), (1, &mut r[i])] {
                            *s = h.run(ch, m.run(ch, a.run(ch, *s)));
                        }
                    }
                }
            }
            "comp" => {
                let (th, ra, at, re, ga) = (self.g("thresh", -18.0), self.g("ratio", 4.0), self.g("attack", 10.0), self.g("release", 200.0), self.g("gain", 4.0));
                if let State::Comp(c) = &mut self.st {
                    c.threshold = th;
                    c.ratio = ra.max(1.0);
                    c.attack = at / 1000.0;
                    c.release = re / 1000.0;
                    c.knee = 6.0;
                    c.makeup_db = ga;
                    for i in 0..n {
                        let (a, b) = c.run(l[i], r[i]);
                        l[i] = a;
                        r[i] = b;
                    }
                }
            }
            "amp" => {
                let (dr, to, lv) = (self.g("drive", 45.0), self.g("tone", 55.0), self.g("level", 60.0));
                let pre = 1.0 + dr / 20.0;
                let k = 1.0 + dr * 0.9;
                let norm = 1.0 / k.tanh();
                if let State::Amp { hp, mid, tone, cab } = &mut self.st {
                    mid.set(800.0, 1.0, (to - 50.0) / 10.0);
                    tone.set(1200.0 + to * 90.0, q_from_db(0.7), 0.0);
                    for i in 0..n {
                        for (ch, s) in [(0, &mut l[i]), (1, &mut r[i])] {
                            let x = hp.run(ch, *s * pre).clamp(-1.0, 1.0);
                            let y = (k * x).tanh() * norm;
                            *s = cab.run(ch, tone.run(ch, mid.run(ch, y))) * lv / 100.0;
                        }
                    }
                }
            }
            "chorus" => {
                let (rate, depth, mix) = (self.g("rate", 0.8), self.g("depth", 50.0) / 100.0, self.g("mix", 50.0) / 100.0);
                if let State::Chorus { d, ph } = &mut self.st {
                    for i in 0..n {
                        let mono = (l[i] + r[i]) * 0.5;
                        let mut w = [0.0f32; 2];
                        for v in 0..2 {
                            d[v].push(mono);
                            let base = 0.016 + v as f32 * 0.007;
                            let t = base + (ph[v] * std::f32::consts::TAU).sin() * depth * 0.004;
                            w[v] = d[v].read(t * sr);
                            let mul = if v == 1 { 1.13 } else { 1.0 };
                            ph[v] = (ph[v] + rate * mul / sr) % 1.0;
                        }
                        // voice 0 panned left, voice 1 right (pan 0.7)
                        let (pl, pr) = (0.85f32, 0.15f32);
                        let wl = w[0] * pl + w[1] * pr;
                        let wr = w[0] * pr + w[1] * pl;
                        l[i] = l[i] * (1.0 - mix / 2.0) + wl * mix;
                        r[i] = r[i] * (1.0 - mix / 2.0) + wr * mix;
                    }
                }
            }
            "delay" => {
                let idx = (self.g("time", 1.0) as usize).min(DSYNC.len() - 1);
                let dt = DSYNC[idx] * 60.0 / self.bpm as f32 * sr;
                let (fb, tone, mix) = (self.g("feedback", 35.0) / 100.0, self.g("tone", 60.0), self.g("mix", 25.0) / 100.0);
                if let State::Delay { d, lp } = &mut self.st {
                    lp.set(800.0 + tone * 120.0, q_from_db(1.0), 0.0);
                    for i in 0..n {
                        for (ch, s) in [(0, &mut l[i]), (1, &mut r[i])] {
                            let y = lp.run(ch, d[ch].read(dt - 1.0));
                            d[ch].push(*s + y * fb);
                            *s += y * mix;
                        }
                    }
                }
            }
            "reverb" => {
                let (size, tone, mix) = (self.g("size", 2.0), self.g("tone", 60.0), self.g("mix", 25.0) / 100.0);
                if let State::Reverb { rv, pre, lp } = &mut self.st {
                    rv.feedback = (0.7 + 0.28 * ((size - 0.3) / 5.7).clamp(0.0, 1.0)).min(0.985);
                    rv.damp = 0.45 - tone / 100.0 * 0.4;
                    lp.set(1500.0 + tone * 150.0, q_from_db(1.0), 0.0);
                    let pd = 0.015 * sr;
                    for i in 0..n {
                        pre[0].push(l[i]);
                        pre[1].push(r[i]);
                        let (a, b) = rv.run(pre[0].read(pd), pre[1].read(pd));
                        let (a, b) = (lp.run(0, a), lp.run(1, b));
                        l[i] = l[i] * (1.0 - mix / 2.5) + a * mix * 1.6;
                        r[i] = r[i] * (1.0 - mix / 2.5) + b * mix * 1.6;
                    }
                }
            }
            "filter" => {
                let ty = self.g("type", 0.0) as i32;
                let (freq, q, lfo, amt) = (self.g("freq", 2000.0), self.g("q", 1.0), self.g("lfo", 0.0), self.g("amt", 0.0) / 100.0);
                let qq = if ty == 2 { q.max(0.05) } else { q_from_db(q) };
                if let State::Filter { svf, ph } = &mut self.st {
                    for i in 0..n {
                        let f = if lfo > 0.0 { freq + (*ph * std::f32::consts::TAU).sin() * freq * amt * 0.9 } else { freq };
                        *ph = (*ph + lfo / sr) % 1.0;
                        for (ch, s) in [(0, &mut l[i]), (1, &mut r[i])] {
                            let (lp, bp, hp) = svf.run(ch, *s, f, qq, sr);
                            *s = match ty {
                                1 => hp,
                                2 => bp,
                                _ => lp,
                            };
                        }
                    }
                }
            }
            "trem" => {
                let (rate, depth) = (self.g("rate", 5.0), self.g("depth", 50.0) / 100.0);
                if let State::Trem { ph } = &mut self.st {
                    for i in 0..n {
                        let g = 1.0 - depth / 2.0 + depth / 2.0 * (*ph * std::f32::consts::TAU).sin();
                        *ph = (*ph + rate / sr) % 1.0;
                        l[i] *= g;
                        r[i] *= g;
                    }
                }
            }
            "lofi" => {
                let (bits, tone, mix) = (self.g("bits", 6.0).round(), self.g("tone", 4000.0), self.g("mix", 70.0) / 100.0);
                let lv = 2f32.powf(bits) / 2.0;
                if let State::Lofi { lp } = &mut self.st {
                    lp.set(tone, q_from_db(1.0), 0.0);
                    for i in 0..n {
                        for (ch, s) in [(0, &mut l[i]), (1, &mut r[i])] {
                            let q = (s.clamp(-1.0, 1.0) * lv).round() / lv;
                            *s = *s * (1.0 - mix) + lp.run(ch, q) * mix;
                        }
                    }
                }
            }
            "width" => {
                let (w, mix) = (self.g("width", 60.0) / 100.0, self.g("mix", 100.0) / 100.0);
                if let State::Width { d } = &mut self.st {
                    for i in 0..n {
                        d.push(l[i]);
                        let wl = l[i];
                        let wr = d.read(w * 0.022 * sr);
                        l[i] = l[i] * (1.0 - mix) + wl * mix;
                        r[i] = r[i] * (1.0 - mix) + wr * mix;
                    }
                }
            }
            _ => {}
        }
    }
}
