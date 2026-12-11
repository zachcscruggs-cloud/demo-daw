use daw_engine::*;

fn project() -> Project {
    Project::parse(r#"{"bpm":120,"bars":4,"master":0.8,"tracks":[
      {"id":"d","kind":"drums","pats":[[[1,0,0,0,1,0,0,0,1,0,0,0,1,0,0,0]]],"arr":[0,0,0,0],"kit":"Studio","lv":[0.8]},
      {"id":"a","kind":"audio","arm":true,"clips":[]},
      {"id":"s","kind":"synth","syn":{"w1":"sawtooth","w2":"square","cut":800,"a":0.01,"d":0.2,"s":0.5,"r":0.1},"notes":[]}]}"#).unwrap()
}

#[test]
fn take_lines_up_with_the_beat() {
    let sr = 48000.0;
    let mut e = Engine::new(sr);
    e.set_project(project());
    e.manual_latency_ms = Some(10.0); // pretend round trip is 10 ms
    e.play(4.0, Some("a".into()), true); // record from bar 2 with a count-in
    let lat = (0.010 * sr) as usize;
    let mut n = 0usize;
    let (mut l, mut r) = (vec![0.0; 256], vec![0.0; 256]);
    // song beat 4 (record start) happens 4 beats after we start = 2 s
    let start_sample = (2.0 * sr) as usize;
    for _ in 0..(4.0 * sr as f64 / 256.0) as usize {
        let inp: Vec<f32> = (0..256).map(|k| if n + k == start_sample + lat { 1.0 } else { 0.0 }).collect();
        e.process(&mut l, &mut r, &inp);
        n += 256;
    }
    let res = e.stop().expect("take");
    let a = res.audio.expect("audio");
    let first = a.iter().position(|v| *v > 0.5).expect("impulse");
    assert!(first <= 1, "impulse should land at the clip start, got {first}");
    assert_eq!(res.start, 4.0);
}

#[test]
fn live_notes_are_recorded() {
    let sr = 48000.0;
    let mut e = Engine::new(sr);
    e.set_project(project());
    e.play(0.0, Some("s".into()), false);
    let (mut l, mut r) = (vec![0.0; 24000], vec![0.0; 24000]);
    e.process(&mut l, &mut r, &[]); // 0.5 s = beat 1
    e.note_on("s", 60, 0.8);
    e.process(&mut l, &mut r, &[]);
    e.note_off("s", 60);
    let res = e.stop().unwrap();
    assert_eq!(res.notes.len(), 1);
    assert!((res.notes[0].t - 1.0).abs() < 0.01);
    assert!((res.notes[0].d - 1.0).abs() < 0.01);
}

#[test]
fn loop_wraps() {
    let mut p = project();
    p.loop_on = true;
    p.loop_s = 4.0;
    p.loop_e = 8.0;
    let mut e = Engine::new(48000.0);
    e.set_project(p);
    e.play(4.0, None, false);
    let (mut l, mut r) = (vec![0.0; 48000 * 3], vec![0.0; 48000 * 3]);
    e.process(&mut l, &mut r, &[]); // 3 s = 6 beats -> wraps once
    assert!((e.beat() - 6.0).abs() < 0.01, "beat {}", e.beat());
    assert!(l.iter().any(|v| v.abs() > 0.05));
}
