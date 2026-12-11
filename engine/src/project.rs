//! The song, exactly as the screen stores it (the same JSON as the browser version).

use serde::Deserialize;
use std::collections::HashMap;

fn d_vol() -> f32 {
    0.8
}
fn d_one() -> f64 {
    1.0
}
fn d_bpm() -> f64 {
    100.0
}
fn d_bars() -> u32 {
    16
}
fn d_true() -> bool {
    true
}

#[derive(Deserialize, Clone, Debug, Default)]
pub struct Project {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default = "d_bpm")]
    pub bpm: f64,
    #[serde(default = "d_bars")]
    pub bars: u32,
    #[serde(default, rename = "loop")]
    pub loop_on: bool,
    #[serde(default, rename = "loopS")]
    pub loop_s: f64,
    #[serde(default, rename = "loopE")]
    pub loop_e: f64,
    #[serde(default)]
    pub met: bool,
    #[serde(default = "d_vol")]
    pub master: f32,
    #[serde(default)]
    pub tracks: Vec<Track>,
}

#[derive(Deserialize, Clone, Debug, Default)]
pub struct Track {
    pub id: String,
    #[serde(default)]
    pub name: String,
    pub kind: String,
    #[serde(default = "d_vol")]
    pub vol: f32,
    #[serde(default)]
    pub pan: f32,
    #[serde(default)]
    pub mute: bool,
    #[serde(default)]
    pub solo: bool,
    #[serde(default)]
    pub arm: bool,
    #[serde(default)]
    pub fx: Vec<FxDef>,
    // drums
    #[serde(default)]
    pub pats: Vec<Vec<Vec<u8>>>,
    #[serde(default)]
    pub arr: Vec<Option<i32>>,
    #[serde(default)]
    pub kit: String,
    #[serde(default)]
    pub swing: f32,
    #[serde(default)]
    pub lv: Vec<f32>,
    // synth
    #[serde(default)]
    pub syn: Option<SynthParams>,
    #[serde(default)]
    pub notes: Vec<Note>,
    // audio
    #[serde(default)]
    pub clips: Vec<Clip>,
}

#[derive(Deserialize, Clone, Debug)]
pub struct FxDef {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default = "d_true")]
    pub on: bool,
    #[serde(default)]
    pub params: HashMap<String, f64>,
}

#[derive(Deserialize, Clone, Debug)]
pub struct SynthParams {
    pub w1: String,
    pub w2: String,
    #[serde(default)]
    pub o2: f64,
    #[serde(default)]
    pub det: f64,
    #[serde(default)]
    pub mix: f64,
    pub cut: f64,
    #[serde(default)]
    pub res: f64,
    #[serde(default)]
    pub env: f64,
    pub a: f64,
    pub d: f64,
    pub s: f64,
    pub r: f64,
    #[serde(default)]
    pub oct: f64,
    #[serde(default = "d_one")]
    pub vol: f64,
}

#[derive(Deserialize, Clone, Debug)]
pub struct Note {
    pub t: f64,
    pub d: f64,
    pub n: f64,
    #[serde(default = "d_one")]
    pub v: f64,
}

#[derive(Deserialize, Clone, Debug)]
pub struct Clip {
    #[serde(default)]
    pub id: String,
    pub buf: String,
    pub start: f64,
    #[serde(default)]
    pub off: f64,
    pub len: f64,
    #[serde(default = "d_one")]
    pub gain: f64,
}

impl Project {
    pub fn parse(json: &str) -> Result<Project, String> {
        serde_json::from_str(json).map_err(|e| format!("Project data could not be read: {e}"))
    }
    pub fn song_beats(&self) -> f64 {
        self.bars as f64 * 4.0
    }
    pub fn spb(&self) -> f64 {
        60.0 / self.bpm.clamp(20.0, 400.0)
    }
}

pub const DRUM_IDS: [&str; 8] = ["kick", "snare", "clap", "chh", "ohh", "tomL", "tomH", "rim"];
