//! cargo run --release --example render -- project.json out.wav
use daw_engine::*;
use std::collections::HashMap;
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let json = std::fs::read_to_string(&a[1]).unwrap();
    let p = Project::parse(&json).unwrap();
    let t = std::time::Instant::now();
    let (l, r) = render_offline(&p, &HashMap::new(), 44100.0, None);
    let el = t.elapsed();
    let mut pk = 0f32;
    let mut nan = 0;
    for v in l.iter().chain(r.iter()) { if !v.is_finite() { nan += 1 } pk = pk.max(v.abs()); }
    println!("secs {:.1} rendered in {:?} peak {pk:.3} nan {nan}", l.len() as f32 / 44100.0, el);
    let rms: Vec<String> = l.chunks(44100).map(|c| format!("{:.3}", (c.iter().map(|v| v * v).sum::<f32>() / c.len() as f32).sqrt())).collect();
    println!("rms/s {}", rms.join(" "));
    daw_engine::files::write_wav(std::path::Path::new(&a[2]), 44100, &[&l, &r]).unwrap();
}
