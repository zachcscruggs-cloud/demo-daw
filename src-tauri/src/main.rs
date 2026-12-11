#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod audio;
mod store;

use audio::{IoInfo, OpenReq, Shared};
use base64::Engine as _;
use daw_engine::{files, peaks, render_offline, AudioBuf, Engine, Project, RecNote};
use parking_lot::Mutex;
use serde::Serialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicU8, Ordering::Relaxed};
use std::sync::Arc;
use tauri::State;

struct App {
    sh: Arc<Shared>,
    io: Mutex<Option<audio::Io>>,
    io_error: Mutex<Option<String>>,
    /// latest song from the screen, re-applied when the sound card changes
    last_json: Mutex<String>,
}

type R<T> = Result<T, String>;

fn new_id() -> String {
    let n = store::now_ms();
    let r: u32 = (n as u32).wrapping_mul(2654435761) ^ (std::process::id() << 7);
    format!("n{:x}{:x}", n, r)
}

/// Make sure every recording a song uses is in memory.
fn ensure_bufs(app: &App, json: &str) {
    let need: Vec<String> = {
        let e = app.sh.engine.lock();
        store::used_bufs(json).into_iter().filter(|b| !e.bufs.contains_key(b)).collect()
    };
    if need.is_empty() {
        return;
    }
    let mut loaded = Vec::new();
    for id in need {
        if let Ok(b) = store::read_wav(&store::audio_path(&id)) {
            loaded.push((id, Arc::new(b)));
        }
    }
    let mut e = app.sh.engine.lock();
    for (id, b) in loaded {
        e.bufs.insert(id, b);
    }
}

fn apply(app: &App, json: &str) -> R<()> {
    let p = Project::parse(json)?;
    ensure_bufs(app, json);
    app.sh.engine.lock().set_project(p);
    *app.last_json.lock() = json.to_string();
    Ok(())
}

#[derive(Serialize)]
struct Devices {
    hosts: Vec<audio::HostOut>,
    current: Option<IoInfo>,
    error: Option<String>,
}

#[tauri::command]
async fn audio_devices(app: State<'_, App>) -> R<Devices> {
    let hosts = audio::list();
    Ok(Devices { hosts, current: app.io.lock().as_ref().map(|i| i.info.clone()), error: app.io_error.lock().clone() })
}

#[tauri::command]
async fn open_audio(app: State<'_, App>, req: OpenReq) -> R<IoInfo> {
    // close the old streams first: ASIO drivers allow one user at a time
    app.io.lock().take();
    *app.sh.error.lock() = None;
    let sh = app.sh.clone();
    let json = app.last_json.lock().clone();
    let make = move |sr: u32| {
        let mut e = sh.engine.lock();
        if (e.sr - sr as f32).abs() > 0.5 {
            let mut n = Engine::new(sr as f32);
            n.bufs = std::mem::take(&mut e.bufs);
            n.monitor = e.monitor;
            n.manual_latency_ms = e.manual_latency_ms;
            if let Ok(p) = Project::parse(&json) {
                n.set_project(p);
            }
            *e = n;
        }
    };
    match audio::open(req, app.sh.clone(), make) {
        Ok(io) => {
            let info = io.info.clone();
            #[cfg(debug_assertions)]
            eprintln!("audio open: {info:?}");
            *app.io.lock() = Some(io);
            *app.io_error.lock() = None;
            Ok(info)
        }
        Err(e) => {
            #[cfg(debug_assertions)]
            eprintln!("audio open failed: {e}");
            *app.io_error.lock() = Some(e.clone());
            Err(e)
        }
    }
}

#[tauri::command]
fn set_project(app: State<'_, App>, json: String) -> R<()> {
    apply(&app, &json)
}

#[tauri::command]
fn play(app: State<'_, App>, json: String, from: f64, rec_track: Option<String>, count_in: bool) -> R<()> {
    apply(&app, &json)?;
    if app.io.lock().is_none() {
        return Err("No sound card is open. Pick one on the Recording tab.".into());
    }
    let mut e = app.sh.engine.lock();
    e.all_notes_off();
    e.play(from, rec_track, count_in);
    Ok(())
}

#[derive(Serialize)]
struct Take {
    buf: String,
    len: f64,
    sr: u32,
    peaks: Vec<f32>,
}

#[derive(Serialize)]
struct StopOut {
    track: Option<String>,
    start: f64,
    take: Option<Take>,
    notes: Vec<RecNote>,
    error: Option<String>,
}

#[tauri::command]
async fn stop(app: State<'_, App>) -> R<StopOut> {
    let (res, sr) = {
        let mut e = app.sh.engine.lock();
        (e.stop(), e.sr as u32)
    };
    let mut out = StopOut { track: None, start: 0.0, take: None, notes: Vec::new(), error: None };
    let Some(res) = res else { return Ok(out) };
    out.track = Some(res.track);
    out.start = res.start;
    out.notes = res.notes;
    if let Some(data) = res.audio {
        if data.len() as f32 > sr as f32 * 0.1 {
            let id = new_id();
            if let Err(e) = files::write_wav_f32(&store::audio_path(&id), sr, &[&data]) {
                out.error = Some(format!("The take couldn't be saved to disk: {e}"));
            }
            let buf = AudioBuf { sr, ch: vec![data] };
            let take = Take { buf: id.clone(), len: buf.len_secs(), sr, peaks: peaks(&buf) };
            app.sh.engine.lock().bufs.insert(id, Arc::new(buf));
            out.take = Some(take);
        }
    }
    Ok(out)
}

#[derive(Serialize)]
struct Status {
    playing: bool,
    ended: bool,
    rec: bool,
    beat: f64,
    meter: f32,
    input: f32,
    latency_ms: f32,
    out_ms: f32,
    cal: Option<Result<f32, String>>,
    error: Option<String>,
}

#[tauri::command]
fn status(app: State<'_, App>) -> Status {
    let mut e = app.sh.engine.lock();
    let sr = e.sr;
    let s = Status {
        playing: e.playing,
        ended: e.ended,
        rec: e.recording(),
        beat: e.beat() - e.out_latency as f64 * e.project().bpm / 60.0 / sr as f64,
        meter: e.meter,
        input: e.in_meter,
        latency_ms: e.io_latency as f32 / sr * 1000.0,
        out_ms: e.out_latency as f32 / sr * 1000.0,
        cal: e.cal_result.take(),
        error: app.sh.error.lock().clone(),
    };
    e.ended = false;
    s
}

#[tauri::command]
fn note(app: State<'_, App>, track: String, n: i32, vel: f32, on: bool) {
    let mut e = app.sh.engine.lock();
    if on {
        e.note_on(&track, n, vel)
    } else {
        e.note_off(&track, n)
    }
}

#[tauri::command]
fn all_notes_off(app: State<'_, App>) {
    app.sh.engine.lock().all_notes_off();
}

#[tauri::command]
fn preview_drum(app: State<'_, App>, row: usize) {
    app.sh.engine.lock().preview_drum(row);
}

#[tauri::command]
fn preview_note(app: State<'_, App>, track: String, n: i32) {
    app.sh.engine.lock().preview_note(&track, n);
}

#[tauri::command]
fn set_input(app: State<'_, App>, chan: String, monitor: bool, lat_ms: Option<f32>) {
    app.sh.chan.store(
        match chan.as_str() {
            "2" => 1,
            "mix" => 2,
            _ => 0,
        },
        Relaxed,
    );
    let mut e = app.sh.engine.lock();
    e.monitor = monitor;
    e.manual_latency_ms = lat_ms;
}

#[tauri::command]
fn calibrate(app: State<'_, App>) -> R<()> {
    if app.io.lock().as_ref().map(|i| i.info.input.is_none()).unwrap_or(true) {
        return Err("No input is open, so there's nothing to measure with.".into());
    }
    let mut e = app.sh.engine.lock();
    if e.playing {
        e.stop();
    }
    e.start_calibration();
    Ok(())
}

#[derive(Serialize)]
struct PeaksOut {
    sr: u32,
    p: Vec<f32>,
}

#[tauri::command]
async fn get_peaks(app: State<'_, App>, buf: String) -> R<PeaksOut> {
    let have = app.sh.engine.lock().bufs.get(&buf).cloned();
    let b = match have {
        Some(b) => b,
        None => {
            let b = Arc::new(store::read_wav(&store::audio_path(&buf))?);
            app.sh.engine.lock().bufs.insert(buf.clone(), b.clone());
            b
        }
    };
    Ok(PeaksOut { sr: b.sr, p: peaks(&b) })
}

#[tauri::command]
async fn import_audio(app: State<'_, App>, path: String) -> R<Take> {
    let b = files::decode_file(Path::new(&path))?;
    let id = new_id();
    let refs: Vec<&[f32]> = b.ch.iter().map(|c| c.as_slice()).collect();
    files::write_wav_f32(&store::audio_path(&id), b.sr, &refs)?;
    let t = Take { buf: id.clone(), len: b.len_secs(), sr: b.sr, peaks: peaks(&b) };
    app.sh.engine.lock().bufs.insert(id, Arc::new(b));
    Ok(t)
}

#[tauri::command]
async fn list_projects() -> R<Vec<store::IdeaInfo>> {
    Ok(store::list_ideas())
}

#[tauri::command]
async fn save_project(id: String, name: String, json: String) -> R<()> {
    store::save_idea(&id, &name, &json)
}

#[tauri::command]
async fn load_project(app: State<'_, App>, id: String) -> R<String> {
    let idea = store::load_idea(&id)?;
    apply(&app, &idea.state)?;
    Ok(idea.state)
}

#[tauri::command]
async fn delete_project(id: String, keep_json: String) -> R<()> {
    store::delete_idea(&id, &store::used_bufs(&keep_json))
}

fn bufs_snapshot(app: &App) -> HashMap<String, Arc<AudioBuf>> {
    app.sh.engine.lock().bufs.clone()
}

#[tauri::command]
async fn export_wav(app: State<'_, App>, path: String, json: String, stems: bool) -> R<Vec<String>> {
    let p = Project::parse(&json)?;
    ensure_bufs(&app, &json);
    let bufs = bufs_snapshot(&app);
    let sr = 44100u32;
    let path = PathBuf::from(path);
    let mut written = Vec::new();
    if stems {
        let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("idea").to_string();
        let dir = path.parent().map(|d| d.to_path_buf()).unwrap_or_default();
        for t in &p.tracks {
            let (l, r) = render_offline(&p, &bufs, sr as f32, Some(t.id.clone()));
            let name: String = t.name.chars().filter(|c| c.is_alphanumeric() || *c == ' ' || *c == '-').collect();
            let f = dir.join(format!("{stem} - {}.wav", name.trim()));
            files::write_wav(&f, sr, &[&l, &r])?;
            written.push(f.display().to_string());
        }
    } else {
        let (l, r) = render_offline(&p, &bufs, sr as f32, None);
        files::write_wav(&path, sr, &[&l, &r])?;
        written.push(path.display().to_string());
    }
    Ok(written)
}

/// Same backup format as the browser version, so ideas move both ways.
#[tauri::command]
async fn export_project_file(app: State<'_, App>, path: String, json: String) -> R<()> {
    ensure_bufs(&app, &json);
    let bufs = bufs_snapshot(&app);
    let mut out = serde_json::Map::new();
    for id in store::used_bufs(&json) {
        let Some(b) = bufs.get(&id) else { continue };
        let ch: Vec<String> = b
            .ch
            .iter()
            .map(|c| {
                let bytes: Vec<u8> = c.iter().flat_map(|v| ((v.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes()).collect();
                base64::engine::general_purpose::STANDARD.encode(bytes)
            })
            .collect();
        out.insert(id, serde_json::json!({ "sr": b.sr, "ch": ch }));
    }
    let state: serde_json::Value = serde_json::from_str(&json).map_err(|e| e.to_string())?;
    let doc = serde_json::json!({ "format": "demo-daw", "version": 1, "state": state, "buffers": out });
    std::fs::write(&path, serde_json::to_vec(&doc).map_err(|e| e.to_string())?).map_err(|e| e.to_string())
}

#[tauri::command]
async fn import_project_file(app: State<'_, App>, path: String) -> R<String> {
    let doc: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).map_err(|e| e.to_string())?).map_err(|_| "That isn't a Demo DAW project file".to_string())?;
    if doc["format"] != "demo-daw" {
        return Err("That isn't a Demo DAW project file".into());
    }
    if let Some(bufs) = doc["buffers"].as_object() {
        for (id, r) in bufs {
            let sr = r["sr"].as_u64().unwrap_or(44100) as u32;
            let ch: Vec<Vec<f32>> = r["ch"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|s| base64::engine::general_purpose::STANDARD.decode(s.as_str()?).ok())
                        .map(|bytes| bytes.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32767.0).collect())
                        .collect()
                })
                .unwrap_or_default();
            if ch.is_empty() {
                continue;
            }
            let refs: Vec<&[f32]> = ch.iter().map(|c| c.as_slice()).collect();
            files::write_wav_f32(&store::audio_path(id), sr, &refs)?;
            app.sh.engine.lock().bufs.insert(id.clone(), Arc::new(AudioBuf { sr, ch }));
        }
    }
    Ok(doc["state"].to_string())
}

#[tauri::command]
fn debug_log(msg: String) {
    eprintln!("ui: {msg}");
}

#[tauri::command]
fn ideas_folder() -> String {
    store::root().display().to_string()
}

fn main() {
    let sh = Arc::new(Shared {
        engine: Mutex::new(Engine::new(48000.0)),
        chan: AtomicU8::new(0),
        out_lat_us: AtomicU32::new(0),
        in_lat_us: AtomicU32::new(0),
        ring_fill: AtomicU32::new(0),
        error: Mutex::new(None),
    });
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(App { sh, io: Mutex::new(None), io_error: Mutex::new(None), last_json: Mutex::new(String::new()) })
        .invoke_handler(tauri::generate_handler![
            audio_devices,
            open_audio,
            set_project,
            play,
            stop,
            status,
            note,
            all_notes_off,
            preview_drum,
            preview_note,
            set_input,
            calibrate,
            get_peaks,
            import_audio,
            list_projects,
            save_project,
            load_project,
            delete_project,
            export_wav,
            export_project_file,
            import_project_file,
            ideas_folder,
            debug_log
        ])
        .setup(|app| {
            // developer smoke test: DAW_SELFTEST=path/to/script.js runs that script in the window
            if let Ok(path) = std::env::var("DAW_SELFTEST") {
                use tauri::Manager;
                let js = std::fs::read_to_string(path).unwrap_or_default();
                let w = app.get_webview_window("main").expect("window");
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_secs(3));
                    let _ = w.eval(&js);
                });
            }
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("Demo DAW failed to start");
}
