//! The song player: schedules drums, notes and clips, runs each track's effects,
//! records takes and live notes, and mixes to stereo. Used both by the live audio
//! callback and by the offline WAV export, so both sound the same.

use crate::drums::{Click, DrumHit};
use crate::dsp::{Biquad, Compressor, FilterType, Smooth};
use crate::fx::Fx;
use crate::project::{Project, Track};
use crate::synth::Voice;
use serde::Serialize;
use std::collections::HashMap;
use std::sync::Arc;

const BLOCK: usize = 64;

pub struct AudioBuf {
    pub sr: u32,
    pub ch: Vec<Vec<f32>>,
}

impl AudioBuf {
    pub fn len_secs(&self) -> f64 {
        self.ch.first().map(|c| c.len()).unwrap_or(0) as f64 / self.sr as f64
    }
}

struct TrackRt {
    id: String,
    fx: Vec<Fx>,
    lofi: Option<Biquad>,
    hits: Vec<DrumHit>,
    voices: Vec<Voice>,
    l: Vec<f32>,
    r: Vec<f32>,
    mono: Vec<f32>,
    vol: Smooth,
    gl: Smooth,
    gr: Smooth,
    peak: f32,
}

#[derive(Serialize, Clone, Debug)]
pub struct RecNote {
    pub t: f64,
    pub d: f64,
    pub n: i32,
    pub v: f32,
}

struct RecState {
    track: String,
    audio: bool,
    start_beat: f64,
    data: Vec<f32>,
    start_idx: Option<usize>,
    notes: Vec<RecNote>,
    pending: HashMap<i32, (f64, f32)>,
}

/// What a recording produced, handed back on stop.
pub struct StopResult {
    pub track: String,
    pub start: f64,
    pub audio: Option<Vec<f32>>,
    pub notes: Vec<RecNote>,
}

struct Cal {
    t: usize,
    clicks: Vec<usize>,
    data: Vec<f32>,
}

pub struct Engine {
    pub sr: f32,
    proj: Project,
    tracks: Vec<TrackRt>,
    pub bufs: HashMap<String, Arc<AudioBuf>>,
    pub playing: bool,
    beat: f64,
    loop_active: bool,
    rec: Option<RecState>,
    clicks: Vec<Click>,
    master: Smooth,
    limiter: Compressor,
    seed: u32,
    ml: Vec<f32>,
    mr: Vec<f32>,
    // live input
    pub monitor: bool,
    /// round trip estimate from the audio driver, in samples
    pub io_latency: usize,
    /// output-only part of it, for timing live-played notes
    pub out_latency: usize,
    /// manual or measured correction in ms; None = use the driver's numbers
    pub manual_latency_ms: Option<f32>,
    pub meter: f32,
    pub in_meter: f32,
    cal: Option<Cal>,
    pub cal_result: Option<Result<f32, String>>,
    pub only: Option<String>,
    /// set when the song ran to its end and stopped by itself
    pub ended: bool,
}

fn pan_gains(pan: f32) -> (f32, f32) {
    // equal power, unity at centre
    let a = (pan.clamp(-1.0, 1.0) + 1.0) * std::f32::consts::FRAC_PI_4;
    (a.cos() * std::f32::consts::SQRT_2, a.sin() * std::f32::consts::SQRT_2)
}

impl Engine {
    pub fn new(sr: f32) -> Engine {
        let mut lim = Compressor::new(sr);
        lim.threshold = -3.0;
        lim.ratio = 20.0;
        lim.knee = 0.0;
        lim.attack = 0.001;
        lim.release = 0.08;
        lim.auto_makeup = false;
        Engine {
            sr,
            proj: Project { bpm: 100.0, bars: 16, master: 0.8, ..Default::default() },
            tracks: Vec::new(),
            bufs: HashMap::new(),
            playing: false,
            beat: 0.0,
            loop_active: false,
            rec: None,
            clicks: Vec::new(),
            master: Smooth::new(0.8, sr, 20.0),
            limiter: lim,
            seed: 12345,
            ml: vec![0.0; BLOCK],
            mr: vec![0.0; BLOCK],
            monitor: false,
            io_latency: 0,
            out_latency: 0,
            manual_latency_ms: None,
            meter: 0.0,
            in_meter: 0.0,
            cal: None,
            cal_result: None,
            only: None,
            ended: false,
        }
    }

    pub fn project(&self) -> &Project {
        &self.proj
    }

    pub fn beat(&self) -> f64 {
        self.beat
    }

    pub fn recording(&self) -> bool {
        self.rec.is_some()
    }

    /// Swap in a new version of the song, keeping effect tails and playing voices.
    pub fn set_project(&mut self, p: Project) {
        let mut old: HashMap<String, TrackRt> = self.tracks.drain(..).map(|t| (t.id.clone(), t)).collect();
        let sr = self.sr;
        for t in &p.tracks {
            let mut rt = old.remove(&t.id).unwrap_or_else(|| TrackRt {
                id: t.id.clone(),
                fx: Vec::new(),
                lofi: None,
                hits: Vec::new(),
                voices: Vec::new(),
                l: vec![0.0; BLOCK],
                r: vec![0.0; BLOCK],
                mono: vec![0.0; BLOCK],
                vol: Smooth::new(t.vol * t.vol, sr, 15.0),
                gl: Smooth::new(1.0, sr, 15.0),
                gr: Smooth::new(1.0, sr, 15.0),
                peak: 0.0,
            });
            let mut prev: HashMap<String, Fx> = rt.fx.drain(..).map(|f| (f.id.clone(), f)).collect();
            for def in t.fx.iter().filter(|f| f.on) {
                let fx = match prev.remove(&def.id) {
                    Some(mut f) if f.kind == def.kind => {
                        f.set(&def.params, p.bpm);
                        f
                    }
                    _ => Fx::new(def, sr, p.bpm),
                };
                rt.fx.push(fx);
            }
            if t.kind == "drums" && t.kit == "Lo-fi" {
                if rt.lofi.is_none() {
                    rt.lofi = Some(Biquad::new(FilterType::LowPass, sr, 3200.0, crate::dsp::q_from_db(1.0), 0.0));
                }
            } else {
                rt.lofi = None;
            }
            self.tracks.push(rt);
        }
        let tempo_changed = (p.bpm - self.proj.bpm).abs() > 1e-9;
        self.proj = p;
        if self.playing && self.loop_active {
            self.loop_active = self.proj.loop_on && self.proj.loop_e > self.proj.loop_s;
        }
        let _ = tempo_changed;
    }

    fn track(&self, id: &str) -> Option<&Track> {
        self.proj.tracks.iter().find(|t| t.id == id)
    }

    pub fn play(&mut self, from: f64, rec_track: Option<String>, count_in: bool) {
        let ci = if rec_track.is_some() && count_in { 4.0 } else { 0.0 };
        self.beat = from - ci;
        self.playing = true;
        self.ended = false;
        let p = &self.proj;
        self.loop_active = rec_track.is_none() && p.loop_on && p.loop_e > p.loop_s && from < p.loop_e;
        self.rec = rec_track.and_then(|id| {
            let audio = self.track(&id).map(|t| t.kind == "audio")?;
            Some(RecState {
                track: id,
                audio,
                start_beat: from,
                data: if audio { Vec::with_capacity(self.sr as usize * 120) } else { Vec::new() },
                start_idx: None,
                notes: Vec::new(),
                pending: HashMap::new(),
            })
        });
    }

    pub fn stop(&mut self) -> Option<StopResult> {
        self.playing = false;
        for t in &mut self.tracks {
            for v in &mut t.voices {
                if !v.live {
                    v.release_now();
                }
            }
        }
        let beat = self.beat;
        let rec = self.rec.take()?;
        let mut notes = rec.notes;
        for (n, (t, v)) in rec.pending {
            notes.push(RecNote { t, d: (beat - t).max(0.0625), n, v });
        }
        let audio = if rec.audio {
            rec.start_idx.map(|s| {
                let lat = match self.manual_latency_ms {
                    Some(ms) => (ms / 1000.0 * self.sr) as usize,
                    None => self.io_latency,
                };
                let from = (s + lat).min(rec.data.len());
                rec.data[from..].to_vec()
            })
        } else {
            None
        };
        Some(StopResult { track: rec.track, start: rec.start_beat, audio, notes })
    }

    fn beats_per_sample(&self) -> f64 {
        self.proj.bpm / 60.0 / self.sr as f64
    }

    /// Note played live from the computer keyboard or a MIDI keyboard.
    pub fn note_on(&mut self, track: &str, n: i32, vel: f32) {
        let Some(ti) = self.proj.tracks.iter().position(|t| t.id == track) else { return };
        let Some(sp) = self.proj.tracks[ti].syn.clone() else { return };
        let sr = self.sr;
        let rt = &mut self.tracks[ti];
        for v in rt.voices.iter_mut().filter(|v| v.live && v.note == n) {
            v.release_now();
        }
        rt.voices.push(Voice::new(&sp, n as f32, vel, sr, 0, true));
        let heard = self.beat - self.out_latency as f64 * self.beats_per_sample();
        if self.playing {
            if let Some(r) = self.rec.as_mut().filter(|r| r.track == track && !r.audio) {
                r.pending.insert(n, (heard, vel));
            }
        }
    }

    pub fn note_off(&mut self, track: &str, n: i32) {
        if let Some(ti) = self.proj.tracks.iter().position(|t| t.id == track) {
            for v in self.tracks[ti].voices.iter_mut().filter(|v| v.live && v.note == n) {
                v.release_now();
            }
        }
        let heard = self.beat - self.out_latency as f64 * self.beats_per_sample();
        if let Some(r) = self.rec.as_mut() {
            if let Some((t, v)) = r.pending.remove(&n) {
                if t >= 0.0 {
                    r.notes.push(RecNote { t, d: (heard - t).max(0.0625), n, v });
                }
            }
        }
    }

    pub fn all_notes_off(&mut self) {
        for t in &mut self.tracks {
            for v in t.voices.iter_mut().filter(|v| v.live) {
                v.release_now();
            }
        }
    }

    pub fn preview_drum(&mut self, row: usize) {
        let Some(ti) = self.proj.tracks.iter().position(|t| t.kind == "drums") else { return };
        let t = &self.proj.tracks[ti];
        let lv = t.lv.get(row).copied().unwrap_or(0.8);
        self.seed = self.seed.wrapping_add(1);
        let hit = DrumHit::new(row, &t.kit, 0.85, lv, self.sr, self.seed, 0);
        self.tracks[ti].hits.push(hit);
    }

    pub fn preview_note(&mut self, track: &str, n: i32) {
        let Some(ti) = self.proj.tracks.iter().position(|t| t.id == track) else { return };
        let Some(sp) = self.proj.tracks[ti].syn.clone() else { return };
        let mut v = Voice::new(&sp, n as f32, 0.8, self.sr, 0, false);
        v.release_at((0.25 * self.sr) as usize);
        self.tracks[ti].voices.push(v);
    }

    pub fn start_calibration(&mut self) {
        let sr = self.sr;
        self.cal_result = None;
        self.cal = Some(Cal { t: 0, clicks: (0..7).map(|k| ((0.4 + k as f32 * 0.6) * sr) as usize).collect(), data: Vec::with_capacity((5.0 * sr) as usize) });
    }

    fn finish_calibration(&mut self, c: Cal) {
        let sr = self.sr;
        let all = &c.data;
        let mut found = Vec::new();
        for &i0 in &c.clicks {
            let w = (0.5 * sr) as usize;
            let pre = (0.1 * sr) as usize;
            if i0 < pre || i0 + w > all.len() {
                continue;
            }
            let nz = all[i0 - pre..i0].iter().fold(0f32, |m, v| m.max(v.abs()));
            let pk = all[i0..i0 + w].iter().fold(0f32, |m, v| m.max(v.abs()));
            if pk < 0.01 || pk < nz * 4.0 {
                continue;
            }
            let th = (nz * 2.0).max(pk * 0.3);
            if let Some(k) = all[i0..i0 + w].iter().position(|v| v.abs() > th) {
                found.push(k as f32 / sr);
            }
        }
        if found.len() < 4 {
            self.cal_result = Some(Err("Couldn't hear the clicks. Turn your speakers up, hold the mic near them, and try again.".into()));
            return;
        }
        found.sort_by(|a, b| a.partial_cmp(b).unwrap());
        if found[found.len() - 1] - found[0] > 0.015 {
            self.cal_result = Some(Err("The readings were uneven. Try again somewhere quieter.".into()));
            return;
        }
        self.cal_result = Some(Ok(found[found.len() / 2] * 1000.0));
    }

    /// Render audio. `input` is the mono input (may be empty), aligned with this output block.
    pub fn process(&mut self, out_l: &mut [f32], out_r: &mut [f32], input: &[f32]) {
        let n = out_l.len();
        let mut i = 0;
        while i < n {
            let len = BLOCK.min(n - i);
            let inp = if input.len() >= i + len { &input[i..i + len] } else { &[][..] };
            self.chunk(&mut out_l[i..i + len], &mut out_r[i..i + len], inp);
            i += len;
        }
    }

    fn chunk(&mut self, out_l: &mut [f32], out_r: &mut [f32], input: &[f32]) {
        let len = out_l.len();
        let sr = self.sr;
        for t in &mut self.tracks {
            t.l[..len].fill(0.0);
            t.r[..len].fill(0.0);
            t.mono[..len].fill(0.0);
        }
        self.ml[..len].fill(0.0);
        self.mr[..len].fill(0.0);
        let mut click_buf = [0f32; BLOCK];

        // input bookkeeping
        let in_pk = input.iter().fold(0f32, |m, v| m.max(v.abs()));
        self.in_meter = in_pk.max(self.in_meter * 0.995);
        let data_len_before = self.rec.as_ref().map(|r| r.data.len()).unwrap_or(0);

        if self.playing {
            let bps = self.beats_per_sample();
            let mut i = 0usize;
            while i < len {
                let rem = len - i;
                let mut seg = rem;
                let le = self.proj.loop_e;
                if self.loop_active && self.beat + rem as f64 * bps >= le {
                    seg = (((le - self.beat) / bps).ceil().max(1.0) as usize).min(rem);
                }
                let b0 = self.beat;
                let b1 = b0 + seg as f64 * bps;
                self.schedule(b0, b1, i, bps);
                self.render_clips(b0, i, seg);
                if let Some(r) = self.rec.as_mut() {
                    if r.start_idx.is_none() && r.start_beat >= b0 && r.start_beat < b1 {
                        r.start_idx = Some(data_len_before + i + ((r.start_beat - b0) / bps) as usize);
                    }
                }
                self.beat = b1;
                if self.loop_active && self.beat >= le - 1e-9 {
                    self.beat = self.proj.loop_s + (self.beat - le);
                }
                i += seg;
            }
            if !self.loop_active && self.rec.is_none() && self.beat >= self.proj.song_beats() {
                self.playing = false;
                self.ended = true;
                for t in &mut self.tracks {
                    for v in t.voices.iter_mut().filter(|v| !v.live) {
                        v.release_now();
                    }
                }
            }
        }

        // record input
        if let Some(r) = self.rec.as_mut() {
            if r.audio {
                if input.len() == len {
                    r.data.extend_from_slice(input);
                } else {
                    r.data.extend(std::iter::repeat(0.0).take(len));
                }
            }
        }
        if let Some(c) = self.cal.as_mut() {
            for (k, &at) in c.clicks.iter().enumerate() {
                if at >= c.t && at < c.t + len {
                    self.clicks.push(Click::new(k == 0, sr, at - c.t));
                }
            }
            if input.len() == len {
                c.data.extend_from_slice(input);
            } else {
                c.data.extend(std::iter::repeat(0.0).take(len));
            }
            c.t += len;
            if c.t as f32 > 4.6 * sr {
                let c = self.cal.take().unwrap();
                self.finish_calibration(c);
            }
        }

        // voices, effects, mix
        let any_solo = self.proj.tracks.iter().any(|t| t.solo);
        for ti in 0..self.tracks.len() {
            let def = &self.proj.tracks[ti];
            let audible = match &self.only {
                Some(o) => &def.id == o,
                None => !def.mute && (!any_solo || def.solo),
            };
            let vol_t = if audible { def.vol * def.vol } else { 0.0 };
            let (pl, pr) = pan_gains(def.pan);
            let monitor = self.monitor && def.arm && def.kind == "audio" && input.len() == len;
            let rt = &mut self.tracks[ti];
            for h in &mut rt.hits {
                h.render(&mut rt.mono[..len]);
            }
            rt.hits.retain(|h| !h.done());
            for v in &mut rt.voices {
                v.render(&mut rt.mono[..len]);
            }
            rt.voices.retain(|v| !v.done());
            if let Some(lp) = rt.lofi.as_mut() {
                for s in &mut rt.mono[..len] {
                    *s = lp.run(0, *s);
                }
            }
            for k in 0..len {
                let m = rt.mono[k] + if monitor { input[k] } else { 0.0 };
                rt.l[k] += m;
                rt.r[k] += m;
            }
            for f in &mut rt.fx {
                f.process(&mut rt.l[..len], &mut rt.r[..len]);
            }
            let mut pk = 0f32;
            for k in 0..len {
                let g = rt.vol.next(vol_t);
                let a = rt.l[k] * g * rt.gl.next(pl);
                let b = rt.r[k] * g * rt.gr.next(pr);
                pk = pk.max(a.abs()).max(b.abs());
                self.ml[k] += a;
                self.mr[k] += b;
            }
            rt.peak = pk.max(rt.peak * 0.99);
        }

        for c in &mut self.clicks {
            c.render(&mut click_buf[..len]);
        }
        self.clicks.retain(|c| !c.done());

        let mg = self.proj.master;
        let mut pk = 0f32;
        for k in 0..len {
            let g = self.master.next(mg);
            let (a, b) = self.limiter.run(self.ml[k] * g, self.mr[k] * g);
            let a = (a + click_buf[k]).clamp(-1.0, 1.0);
            let b = (b + click_buf[k]).clamp(-1.0, 1.0);
            pk = pk.max(a.abs()).max(b.abs());
            out_l[k] = a;
            out_r[k] = b;
        }
        self.meter = pk.max(self.meter * 0.99);
    }

    fn schedule(&mut self, b0: f64, b1: f64, off: usize, bps: f64) {
        let sr = self.sr;
        let song = self.proj.song_beats();
        let spb = self.proj.spb();
        let wait = |b: f64| off + ((b - b0) / bps).max(0.0) as usize;
        for ti in 0..self.proj.tracks.len() {
            let t = &self.proj.tracks[ti];
            match t.kind.as_str() {
                "drums" => {
                    let s_lo = (b0 * 4.0).floor() as i64 - 1;
                    let s_hi = (b1 * 4.0).ceil() as i64 + 1;
                    for s in s_lo..=s_hi {
                        if s < 0 {
                            continue;
                        }
                        let bar = (s / 16) as usize;
                        if bar >= self.proj.bars as usize {
                            continue;
                        }
                        let Some(Some(pi)) = t.arr.get(bar).copied() else { continue };
                        if pi < 0 {
                            continue;
                        }
                        let Some(pat) = t.pats.get(pi as usize) else { continue };
                        let st = (s % 16) as usize;
                        let sw = if st % 2 == 1 { t.swing as f64 / 100.0 * 0.11 } else { 0.0 };
                        let sb = s as f64 / 4.0 + sw;
                        if sb < b0 || sb >= b1 {
                            continue;
                        }
                        for (row, steps) in pat.iter().enumerate() {
                            let v = steps.get(st).copied().unwrap_or(0);
                            if v == 0 {
                                continue;
                            }
                            self.seed = self.seed.wrapping_add(1);
                            let lv = t.lv.get(row).copied().unwrap_or(0.8);
                            let hit = DrumHit::new(row, &t.kit, if v == 2 { 1.0 } else { 0.7 }, lv, sr, self.seed, wait(sb));
                            self.tracks[ti].hits.push(hit);
                        }
                    }
                }
                "synth" => {
                    let Some(sp) = &t.syn else { continue };
                    for nt in &t.notes {
                        if nt.t >= b0 && nt.t < b1 && nt.t < song {
                            let mut v = Voice::new(sp, nt.n as f32, nt.v as f32, sr, wait(nt.t), false);
                            v.release_at((nt.d * spb * sr as f64) as usize);
                            self.tracks[ti].voices.push(v);
                        }
                    }
                }
                _ => {}
            }
        }
        let count_in_until = self.rec.as_ref().map(|r| r.start_beat);
        let mut b = b0.ceil();
        while b < b1 {
            if self.proj.met || count_in_until.is_some_and(|s| b < s) {
                let accent = (b as i64).rem_euclid(4) == 0;
                self.clicks.push(Click::new(accent, sr, wait(b)));
            }
            b += 1.0;
        }
    }

    fn render_clips(&mut self, b0: f64, off: usize, len: usize) {
        let spb = self.proj.spb();
        let sr = self.sr as f64;
        let t0 = b0 * spb;
        let t1 = t0 + len as f64 / sr;
        for ti in 0..self.proj.tracks.len() {
            let t = &self.proj.tracks[ti];
            if t.kind != "audio" {
                continue;
            }
            for c in &t.clips {
                let cs = c.start * spb;
                if t1 <= cs || t0 >= cs + c.len {
                    continue;
                }
                let Some(buf) = self.bufs.get(&c.buf) else { continue };
                let bsr = buf.sr as f64;
                let rt = &mut self.tracks[ti];
                let g = c.gain as f32;
                for k in 0..len {
                    let pos = t0 + k as f64 / sr - cs;
                    if pos < 0.0 || pos >= c.len {
                        continue;
                    }
                    let x = (c.off + pos) * bsr;
                    let i = x.floor() as usize;
                    let fr = (x - i as f64) as f32;
                    let get = |ch: &Vec<f32>| {
                        let a = ch.get(i).copied().unwrap_or(0.0);
                        let b = ch.get(i + 1).copied().unwrap_or(a);
                        a + (b - a) * fr
                    };
                    let l = get(&buf.ch[0]) * g;
                    let r = if buf.ch.len() > 1 { get(&buf.ch[1]) * g } else { l };
                    rt.l[off + k] += l;
                    rt.r[off + k] += r;
                }
            }
        }
    }
}

/// Render the whole song (or one track) to stereo, as heard, for export.
pub fn render_offline(proj: &Project, bufs: &HashMap<String, Arc<AudioBuf>>, sr: f32, only: Option<String>) -> (Vec<f32>, Vec<f32>) {
    let mut e = Engine::new(sr);
    let mut p = proj.clone();
    p.met = false;
    p.loop_on = false;
    e.set_project(p);
    e.bufs = bufs.clone();
    e.only = only;
    e.master = Smooth::new(proj.master, sr, 20.0);
    e.play(0.0, None, false);
    let total = ((proj.song_beats() * proj.spb() + 3.0) * sr as f64) as usize;
    let mut l = vec![0.0; total];
    let mut r = vec![0.0; total];
    let mut i = 0;
    while i < total {
        let n = 1024.min(total - i);
        let (a, b) = (&mut l[i..i + n], &mut r[i..i + n]);
        if !e.playing {
            // keep running so tails ring out after the last bar
            e.process(a, b, &[]);
        } else {
            e.process(a, b, &[]);
        }
        i += n;
    }
    (l, r)
}

/// Waveform overview: loudest sample in each run of 256, scaled up if the take is quiet.
pub fn peaks(buf: &AudioBuf) -> Vec<f32> {
    let n = buf.ch.first().map(|c| c.len()).unwrap_or(0).div_ceil(256);
    let mut p = vec![0f32; n];
    for ch in &buf.ch {
        for (i, chunk) in ch.chunks(256).enumerate() {
            let m = chunk.iter().fold(0f32, |m, v| m.max(v.abs()));
            if m > p[i] {
                p[i] = m;
            }
        }
    }
    let mx = p.iter().fold(0f32, |m, v| m.max(*v));
    if mx > 0.0 && mx < 0.5 {
        for v in &mut p {
            *v = (*v * 0.5 / mx).min(1.0);
        }
    }
    p
}
