//! Talks to the sound card. On Windows this prefers ASIO (lowest delay) and falls back to WASAPI.
//! The input stream feeds a small ring buffer; the output callback reads it and runs the engine.

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SampleFormat, SizedSample};
use daw_engine::Engine;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::str::FromStr;
use std::sync::atomic::{AtomicU32, AtomicU8, Ordering::Relaxed};
use std::sync::{mpsc, Arc};

pub struct Shared {
    pub engine: Mutex<Engine>,
    /// 0 = input 1, 1 = input 2, 2 = both mixed
    pub chan: AtomicU8,
    pub out_lat_us: AtomicU32,
    pub in_lat_us: AtomicU32,
    pub ring_fill: AtomicU32,
    pub error: Mutex<Option<String>>,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct IoInfo {
    pub host: String,
    pub input: Option<String>,
    pub input_id: Option<String>,
    pub output: String,
    pub output_id: String,
    pub sr: u32,
    pub buffer: u32,
    pub input_channels: u16,
}

#[derive(Deserialize, Default, Debug, Clone)]
pub struct OpenReq {
    pub host: Option<String>,
    pub input: Option<String>,
    pub output: Option<String>,
    pub buffer: Option<u32>,
}

#[derive(Serialize)]
pub struct DevOut {
    pub id: String,
    pub name: String,
}

#[derive(Serialize)]
pub struct HostOut {
    pub id: String,
    pub name: String,
    pub inputs: Vec<DevOut>,
    pub outputs: Vec<DevOut>,
}

fn dev_name<D: DeviceTrait>(d: &D) -> String {
    d.description().map(|x| x.name().to_string()).unwrap_or_else(|_| "Unknown device".into())
}

pub fn list() -> Vec<HostOut> {
    let mut out = Vec::new();
    for hid in cpal::available_hosts() {
        let Ok(host) = cpal::host_from_id(hid) else { continue };
        let map = |it: Option<Box<dyn Iterator<Item = cpal::Device>>>| -> Vec<DevOut> {
            it.map(|i| i.filter_map(|d| Some(DevOut { id: d.id().ok()?.to_string(), name: dev_name(&d) })).collect()).unwrap_or_default()
        };
        let inputs = map(host.input_devices().ok().map(|i| Box::new(i) as Box<dyn Iterator<Item = cpal::Device>>));
        let outputs = map(host.output_devices().ok().map(|i| Box::new(i) as Box<dyn Iterator<Item = cpal::Device>>));
        out.push(HostOut { id: hid.to_string(), name: hid.name().to_string(), inputs, outputs });
    }
    out
}

pub struct Io {
    stop: mpsc::Sender<()>,
    pub info: IoInfo,
}

impl Drop for Io {
    fn drop(&mut self) {
        let _ = self.stop.send(());
    }
}

fn pick_host(req: &OpenReq) -> cpal::Host {
    let hosts = cpal::available_hosts();
    if let Some(name) = &req.host {
        if let Some(h) = hosts.iter().find(|h| h.to_string() == *name) {
            if let Ok(h) = cpal::host_from_id(*h) {
                return h;
            }
        }
    }
    // prefer ASIO when a driver is installed
    if let Some(h) = hosts.iter().find(|h| h.to_string() == "asio") {
        if let Ok(h) = cpal::host_from_id(*h) {
            if h.output_devices().map(|mut d| d.next().is_some()).unwrap_or(false) {
                return h;
            }
        }
    }
    cpal::default_host()
}

fn find(host: &cpal::Host, id: &Option<String>) -> Option<cpal::Device> {
    let id = cpal::DeviceId::from_str(id.as_ref()?).ok()?;
    host.device_by_id(&id)
}

/// Open the sound card. Blocks until streams run or fail. `make_engine` is called with the
/// sample rate so the engine can be rebuilt to match.
pub fn open(req: OpenReq, shared: Arc<Shared>, make_engine: impl FnOnce(u32) + Send + 'static) -> Result<Io, String> {
    let (tx, rx) = mpsc::channel::<Result<IoInfo, String>>();
    let (stop_tx, stop_rx) = mpsc::channel::<()>();
    std::thread::Builder::new()
        .name("audio-io".into())
        .spawn(move || {
            let r = run(req, shared, make_engine);
            match r {
                Ok((streams, info)) => {
                    let _ = tx.send(Ok(info));
                    let _ = stop_rx.recv();
                    drop(streams);
                }
                Err(e) => {
                    let _ = tx.send(Err(e));
                }
            }
        })
        .map_err(|e| e.to_string())?;
    let info = rx.recv().map_err(|_| "The audio thread stopped unexpectedly".to_string())??;
    Ok(Io { stop: stop_tx, info })
}

type Streams = (cpal::Stream, Option<cpal::Stream>);

fn run(req: OpenReq, shared: Arc<Shared>, make_engine: impl FnOnce(u32)) -> Result<(Streams, IoInfo), String> {
    let host = pick_host(&req);
    let is_asio = host.id().to_string() == "asio";
    let out_dev = find(&host, &req.output).or_else(|| host.default_output_device()).ok_or("No output device found")?;
    let in_dev = if is_asio {
        // an ASIO driver is one device for both directions
        Some(out_dev.clone()).filter(|d| d.supports_input())
    } else {
        find(&host, &req.input).or_else(|| host.default_input_device())
    };

    let out_sup = out_dev.default_output_config().map_err(|e| format!("Output device: {e}"))?;
    let sr = out_sup.sample_rate();
    let mut out_cfg = out_sup.config();
    if out_cfg.channels > 2 {
        // keep all channels (the driver expects them) but only fill 1 and 2
    }
    if let (Some(b), false) = (req.buffer, is_asio) {
        out_cfg.buffer_size = cpal::BufferSize::Fixed(b);
    }
    make_engine(sr);

    let ring_cap = (sr as usize).max(8192);
    let (prod, cons) = rtrb::RingBuffer::<f32>::new(ring_cap);
    let has_input = in_dev.is_some();

    // input stream
    let mut in_stream = None;
    let mut in_channels = 0;
    let mut in_name = None;
    let mut in_id = None;
    if let Some(dev) = in_dev {
        let pick = dev
            .supported_input_configs()
            .ok()
            .and_then(|mut it| it.find(|c| c.contains_rate(sr)).map(|c| c.with_sample_rate(sr)))
            .or_else(|| dev.default_input_config().ok());
        if let Some(sup) = pick {
            let mut cfg = sup.config();
            if let (Some(b), false) = (req.buffer, is_asio) {
                cfg.buffer_size = cpal::BufferSize::Fixed(b);
            }
            in_channels = cfg.channels;
            in_name = Some(dev_name(&dev));
            in_id = dev.id().ok().map(|i| i.to_string());
            let s = build_input(&dev, sup.sample_format(), cfg, sr, prod, shared.clone());
            match s {
                Ok(s) => in_stream = Some(s),
                Err(e) => *shared.error.lock() = Some(format!("Input couldn't start: {e}")),
            }
        }
    }

    let out_stream = build_output(&out_dev, out_sup.sample_format(), out_cfg, cons, has_input && in_stream.is_some(), shared.clone())?;
    if let Some(s) = &in_stream {
        s.play().map_err(|e| format!("Input couldn't start: {e}"))?;
    }
    out_stream.play().map_err(|e| format!("Output couldn't start: {e}"))?;
    let buffer = out_stream.buffer_size().unwrap_or(0);
    let info = IoInfo {
        host: host.id().to_string(),
        input: in_name,
        input_id: in_id,
        output: dev_name(&out_dev),
        output_id: out_dev.id().map(|i| i.to_string()).unwrap_or_default(),
        sr,
        buffer,
        input_channels: in_channels,
    };
    Ok(((out_stream, in_stream), info))
}

macro_rules! by_format {
    ($fmt:expr, $f:ident, $($args:expr),*) => {
        match $fmt {
            SampleFormat::F32 => $f::<f32>($($args),*),
            SampleFormat::F64 => $f::<f64>($($args),*),
            SampleFormat::I16 => $f::<i16>($($args),*),
            SampleFormat::I32 => $f::<i32>($($args),*),
            SampleFormat::I24 => $f::<cpal::I24>($($args),*),
            SampleFormat::U16 => $f::<u16>($($args),*),
            SampleFormat::I8 => $f::<i8>($($args),*),
            SampleFormat::U8 => $f::<u8>($($args),*),
            other => Err(format!("Sample format {other:?} isn't supported")),
        }
    };
}

fn build_input(dev: &cpal::Device, fmt: SampleFormat, cfg: cpal::StreamConfig, out_sr: u32, prod: rtrb::Producer<f32>, sh: Arc<Shared>) -> Result<cpal::Stream, String> {
    by_format!(fmt, input_typed, dev, cfg, out_sr, prod, sh)
}

fn input_typed<T>(dev: &cpal::Device, cfg: cpal::StreamConfig, out_sr: u32, mut prod: rtrb::Producer<f32>, sh: Arc<Shared>) -> Result<cpal::Stream, String>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let ch = cfg.channels as usize;
    let ratio = cfg.sample_rate as f64 / out_sr as f64; // input samples per output sample
    let mut pos = 0f64;
    let mut prev = 0f32;
    let sh2 = sh.clone();
    dev.build_input_stream::<T, _, _>(
        cfg,
        move |data: &[T], info: &cpal::InputCallbackInfo| {
            let ts = info.timestamp();
            if let Some(d) = ts.callback.checked_duration_since(ts.capture) {
                sh.in_lat_us.store(d.as_micros() as u32, Relaxed);
            }
            let sel = sh.chan.load(Relaxed);
            let frames = data.len() / ch.max(1);
            let get = |i: usize| -> f32 {
                let a = f32::from_sample(data[i * ch]);
                if ch < 2 {
                    return a;
                }
                let b = f32::from_sample(data[i * ch + 1]);
                match sel {
                    1 => b,
                    2 => (a + b) * 0.5,
                    _ => a,
                }
            };
            if (ratio - 1.0).abs() < 1e-9 {
                for i in 0..frames {
                    let _ = prod.push(get(i));
                }
            } else {
                // simple linear resampler for devices running at another rate
                for i in 0..frames {
                    let cur = get(i);
                    while pos <= 1.0 {
                        let _ = prod.push(prev + (cur - prev) * pos as f32);
                        pos += ratio;
                    }
                    pos -= 1.0;
                    prev = cur;
                }
            }
        },
        move |e| *sh2.error.lock() = Some(format!("Input: {e}")),
        None,
    )
    .map_err(|e| e.to_string())
}

fn build_output(dev: &cpal::Device, fmt: SampleFormat, cfg: cpal::StreamConfig, cons: rtrb::Consumer<f32>, has_input: bool, sh: Arc<Shared>) -> Result<cpal::Stream, String> {
    by_format!(fmt, output_typed, dev, cfg, cons, has_input, sh)
}

fn output_typed<T>(dev: &cpal::Device, cfg: cpal::StreamConfig, mut cons: rtrb::Consumer<f32>, has_input: bool, sh: Arc<Shared>) -> Result<cpal::Stream, String>
where
    T: SizedSample + FromSample<f32>,
{
    let ch = cfg.channels as usize;
    let sr = cfg.sample_rate as f32;
    let mut l = vec![0f32; 4096];
    let mut r = vec![0f32; 4096];
    let mut inp = vec![0f32; 4096];
    let sh2 = sh.clone();
    dev.build_output_stream::<T, _, _>(
        cfg,
        move |data: &mut [T], info: &cpal::OutputCallbackInfo| {
            let ts = info.timestamp();
            if let Some(d) = ts.playback.checked_duration_since(ts.callback) {
                sh.out_lat_us.store(d.as_micros() as u32, Relaxed);
            }
            let frames = data.len() / ch.max(1);
            if frames > l.len() {
                l.resize(frames, 0.0);
                r.resize(frames, 0.0);
                inp.resize(frames, 0.0);
            }
            let mut fill = 0;
            if has_input {
                // keep the input queue short so monitoring stays tight
                let avail = cons.slots();
                if avail > frames * 3 {
                    let skip = avail - frames * 2;
                    if let Ok(c) = cons.read_chunk(skip) {
                        c.commit_all();
                    }
                }
                let avail = cons.slots();
                sh.ring_fill.store(avail as u32, Relaxed);
                let n = avail.min(frames);
                if let Ok(c) = cons.read_chunk(n) {
                    let (a, b) = c.as_slices();
                    inp[..a.len()].copy_from_slice(a);
                    inp[a.len()..a.len() + b.len()].copy_from_slice(b);
                    c.commit_all();
                }
                inp[n..frames].fill(0.0);
                fill = avail;
            }
            {
                let mut e = sh.engine.lock();
                let out_lat = sh.out_lat_us.load(Relaxed) as f32 / 1e6;
                let in_lat = sh.in_lat_us.load(Relaxed) as f32 / 1e6;
                e.out_latency = (out_lat * sr) as usize;
                e.io_latency = ((out_lat + in_lat) * sr) as usize + fill;
                let input: &[f32] = if has_input { &inp[..frames] } else { &[] };
                e.process(&mut l[..frames], &mut r[..frames], input);
            }
            for i in 0..frames {
                let fr = &mut data[i * ch..i * ch + ch];
                for (c, s) in fr.iter_mut().enumerate() {
                    let v = match c {
                        0 => l[i],
                        1 => r[i],
                        _ => 0.0,
                    };
                    *s = if ch == 1 { T::from_sample((l[i] + r[i]) * 0.5) } else { T::from_sample(v) };
                }
            }
        },
        move |e| *sh2.error.lock() = Some(format!("Output: {e}")),
        None,
    )
    .map_err(|e| e.to_string())
}
