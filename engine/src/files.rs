//! Reading and writing audio files.

use crate::engine::AudioBuf;
use std::path::Path;

pub fn write_wav(path: &Path, sr: u32, ch: &[&[f32]]) -> Result<(), String> {
    let spec = hound::WavSpec { channels: ch.len() as u16, sample_rate: sr, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
    let mut w = hound::WavWriter::create(path, spec).map_err(|e| e.to_string())?;
    let n = ch.first().map(|c| c.len()).unwrap_or(0);
    for i in 0..n {
        for c in ch {
            w.write_sample((c[i].clamp(-1.0, 1.0) * 32767.0) as i16).map_err(|e| e.to_string())?;
        }
    }
    w.finalize().map_err(|e| e.to_string())
}

/// 32-bit float WAV, used for recorded takes so nothing is lost.
pub fn write_wav_f32(path: &Path, sr: u32, ch: &[&[f32]]) -> Result<(), String> {
    let spec = hound::WavSpec { channels: ch.len() as u16, sample_rate: sr, bits_per_sample: 32, sample_format: hound::SampleFormat::Float };
    let mut w = hound::WavWriter::create(path, spec).map_err(|e| e.to_string())?;
    let n = ch.first().map(|c| c.len()).unwrap_or(0);
    for i in 0..n {
        for c in ch {
            w.write_sample(c[i]).map_err(|e| e.to_string())?;
        }
    }
    w.finalize().map_err(|e| e.to_string())
}

/// Decode any common audio file (wav, mp3, flac, ogg, m4a) into float channels.
pub fn decode_file(path: &Path) -> Result<AudioBuf, String> {
    use symphonia::core::audio::SampleBuffer;
    use symphonia::core::codecs::DecoderOptions;
    use symphonia::core::formats::FormatOptions;
    use symphonia::core::io::MediaSourceStream;
    use symphonia::core::meta::MetadataOptions;
    use symphonia::core::probe::Hint;

    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    let probed = symphonia::default::get_probe()
        .format(&hint, mss, &FormatOptions::default(), &MetadataOptions::default())
        .map_err(|_| "That file type isn't supported".to_string())?;
    let mut format = probed.format;
    let track = format.default_track().ok_or("No audio found in that file")?;
    let tid = track.id;
    let sr = track.codec_params.sample_rate.ok_or("Unknown sample rate")?;
    let mut dec = symphonia::default::get_codecs().make(&track.codec_params, &DecoderOptions::default()).map_err(|e| e.to_string())?;
    let mut chans: Vec<Vec<f32>> = Vec::new();
    loop {
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(_) => break,
        };
        if packet.track_id() != tid {
            continue;
        }
        let decoded = match dec.decode(&packet) {
            Ok(d) => d,
            Err(symphonia::core::errors::Error::DecodeError(_)) => continue,
            Err(_) => break,
        };
        let spec = *decoded.spec();
        let nch = spec.channels.count().max(1);
        let mut sb = SampleBuffer::<f32>::new(decoded.capacity() as u64, spec);
        sb.copy_interleaved_ref(decoded);
        if chans.is_empty() {
            chans = vec![Vec::new(); nch.min(2)];
        }
        for frame in sb.samples().chunks(nch) {
            for (c, v) in chans.iter_mut().enumerate() {
                v.push(frame[c.min(frame.len() - 1)]);
            }
        }
    }
    if chans.is_empty() || chans[0].is_empty() {
        return Err("No audio found in that file".into());
    }
    Ok(AudioBuf { sr, ch: chans })
}
