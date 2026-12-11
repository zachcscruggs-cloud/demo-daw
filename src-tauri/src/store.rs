//! Ideas and takes on disk: Documents\Demo DAW\ideas\*.json and Documents\Demo DAW\audio\*.wav

use daw_engine::AudioBuf;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub fn root() -> PathBuf {
    let base = dirs::document_dir().or_else(dirs::home_dir).unwrap_or_else(|| PathBuf::from("."));
    let r = base.join("Demo DAW");
    let _ = std::fs::create_dir_all(r.join("ideas"));
    let _ = std::fs::create_dir_all(r.join("audio"));
    r
}

pub fn safe_id(id: &str) -> String {
    id.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').take(64).collect()
}

pub fn audio_path(id: &str) -> PathBuf {
    root().join("audio").join(format!("{}.wav", safe_id(id)))
}

fn idea_path(id: &str) -> PathBuf {
    root().join("ideas").join(format!("{}.json", safe_id(id)))
}

#[derive(Serialize, Deserialize)]
pub struct Idea {
    pub id: String,
    pub name: String,
    pub updated: u64,
    pub state: String,
}

#[derive(Serialize)]
pub struct IdeaInfo {
    pub id: String,
    pub name: String,
    pub updated: u64,
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

pub fn save_idea(id: &str, name: &str, state: &str) -> Result<(), String> {
    let idea = Idea { id: id.into(), name: name.into(), updated: now_ms(), state: state.into() };
    let p = idea_path(id);
    let tmp = p.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec(&idea).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, &p).map_err(|e| e.to_string())
}

pub fn load_idea(id: &str) -> Result<Idea, String> {
    let b = std::fs::read(idea_path(id)).map_err(|_| "That idea couldn't be found".to_string())?;
    serde_json::from_slice(&b).map_err(|e| e.to_string())
}

pub fn list_ideas() -> Vec<IdeaInfo> {
    let mut v: Vec<IdeaInfo> = std::fs::read_dir(root().join("ideas"))
        .map(|rd| {
            rd.filter_map(|e| {
                let p = e.ok()?.path();
                if p.extension()? != "json" {
                    return None;
                }
                let i: Idea = serde_json::from_slice(&std::fs::read(&p).ok()?).ok()?;
                Some(IdeaInfo { id: i.id, name: i.name, updated: i.updated })
            })
            .collect()
        })
        .unwrap_or_default();
    v.sort_by(|a, b| b.updated.cmp(&a.updated));
    v
}

/// Buffer ids an idea's clips refer to.
pub fn used_bufs(state: &str) -> Vec<String> {
    let v: serde_json::Value = serde_json::from_str(state).unwrap_or_default();
    let mut out = Vec::new();
    if let Some(ts) = v["tracks"].as_array() {
        for t in ts {
            if let Some(cs) = t["clips"].as_array() {
                for c in cs {
                    if let Some(b) = c["buf"].as_str() {
                        out.push(b.to_string());
                    }
                }
            }
        }
    }
    out
}

pub fn delete_idea(id: &str, keep: &[String]) -> Result<(), String> {
    let _ = std::fs::remove_file(idea_path(id));
    // remove recordings no other idea uses
    let mut used: std::collections::HashSet<String> = keep.iter().cloned().collect();
    for i in list_ideas() {
        if let Ok(idea) = load_idea(&i.id) {
            used.extend(used_bufs(&idea.state));
        }
    }
    if let Ok(rd) = std::fs::read_dir(root().join("audio")) {
        for e in rd.flatten() {
            let p = e.path();
            let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("").to_string();
            if !used.contains(&stem) {
                let _ = std::fs::remove_file(p);
            }
        }
    }
    Ok(())
}

pub fn read_wav(path: &Path) -> Result<AudioBuf, String> {
    let mut r = hound::WavReader::open(path).map_err(|e| e.to_string())?;
    let spec = r.spec();
    let ch = spec.channels.max(1) as usize;
    let samples: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => r.samples::<f32>().map(|s| s.unwrap_or(0.0)).collect(),
        hound::SampleFormat::Int => {
            let scale = 1.0 / (1i64 << (spec.bits_per_sample - 1)) as f32;
            r.samples::<i32>().map(|s| s.unwrap_or(0) as f32 * scale).collect()
        }
    };
    let mut chans = vec![Vec::with_capacity(samples.len() / ch); ch];
    for (i, s) in samples.into_iter().enumerate() {
        chans[i % ch].push(s);
    }
    Ok(AudioBuf { sr: spec.sample_rate, ch: chans })
}
