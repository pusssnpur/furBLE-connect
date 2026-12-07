use a1800_codec::A1800Encoder;
use serde::Serialize;
use std::fs::File;
use std::path::Path;
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::DecoderOptions;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

pub const TARGET_SAMPLE_RATE: u32 = 16_000;
pub const TARGET_BITRATE: u16 = 16_000;
pub const SAMPLES_PER_FRAME: usize = 320;
const GENERALPLUS_HEADER_PREFIX: &[u8] = b"\x00\xff\x00\xffGENERALPLUS SP\x00\x00";
const GENERALPLUS_HEADER_LEN: usize = 0x30;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioConversionResult {
    pub frame_count: usize,
    pub duration_ms: u64,
    pub track_bytes_len: usize,
}

/// Decodes `.mp3`/`.wav` via Symphonia (or reads `.a18` directly) and returns an AMF-ready track:
/// `[u32 LE length = 2 + a18_bytes.len()][u16 LE sample_rate = 16000][a18_bytes...]`.
pub fn encode_audio_file_to_a18_track(path: &str) -> Result<Vec<u8>, String> {
    let p = Path::new(path);
    let ext = p
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    if ext == "a18" {
        return read_a18_as_amf_track(p);
    }

    let (pcm_mono_16k, _) = decode_to_mono_16k_pcm(p)?;
    let a18_bytes = encode_pcm_to_a18_frames(&pcm_mono_16k)?;

    let payload_len = (2 + a18_bytes.len()) as u32;
    let mut track = Vec::with_capacity(4 + 2 + a18_bytes.len());
    track.extend_from_slice(&payload_len.to_le_bytes());
    track.extend_from_slice(&(TARGET_SAMPLE_RATE as u16).to_le_bytes());
    track.extend_from_slice(&a18_bytes);
    Ok(track)
}

fn read_a18_as_amf_track(path: &Path) -> Result<Vec<u8>, String> {
    let raw = std::fs::read(path).map_err(|e| format!("Failed to read .a18 file: {e}"))?;
    let body = if raw.starts_with(GENERALPLUS_HEADER_PREFIX) && raw.len() > GENERALPLUS_HEADER_LEN {
        &raw[GENERALPLUS_HEADER_LEN..]
    } else {
        &raw[..]
    };

    if body.len() >= 6 {
        let declared_len = u32::from_le_bytes([body[0], body[1], body[2], body[3]]) as usize;
        if declared_len + 4 <= body.len() && declared_len >= 2 {
            return Ok(body[..4 + declared_len].to_vec());
        }
    }

    // Fallback: raw A1800 frames without length/rate prefix
    let payload_len = (2 + body.len()) as u32;
    let mut track = Vec::with_capacity(4 + 2 + body.len());
    track.extend_from_slice(&payload_len.to_le_bytes());
    track.extend_from_slice(&(TARGET_SAMPLE_RATE as u16).to_le_bytes());
    track.extend_from_slice(body);
    Ok(track)
}

fn decode_to_mono_16k_pcm(path: &Path) -> Result<(Vec<i16>, u32), String> {
    let file = File::open(path).map_err(|e| format!("Failed to open audio file: {e}"))?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());

    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }

    let probed = symphonia::default::get_probe()
        .format(
            &hint,
            mss,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .map_err(|e| format!("Unsupported or corrupt audio format: {e}"))?;

    let mut format = probed.format;
    let track = format
        .default_track()
        .ok_or_else(|| "No audio track found in file".to_string())?;
    let track_id = track.id;
    let source_rate = track
        .codec_params
        .sample_rate
        .ok_or_else(|| "Unknown audio sample rate".to_string())?;

    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .map_err(|e| format!("Failed to initialize audio decoder: {e}"))?;

    let mut mono_f32: Vec<f32> = Vec::new();
    let mut sample_buf: Option<SampleBuffer<f32>> = None;

    while let Ok(packet) = format.next_packet() {
        if packet.track_id() != track_id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(d) => d,
            Err(symphonia::core::errors::Error::DecodeError(_)) => continue,
            Err(e) => return Err(format!("Audio decode error: {e}")),
        };

        let spec = *decoded.spec();
        let channels = spec.channels.count().max(1);
        let frames = decoded.frames();

        let buf = sample_buf.get_or_insert_with(|| {
            SampleBuffer::<f32>::new(decoded.capacity() as u64, spec)
        });
        buf.copy_interleaved_ref(decoded);

        let samples = buf.samples();
        for frame_idx in 0..frames {
            let start = frame_idx * channels;
            let mut sum = 0.0f32;
            for ch in 0..channels {
                if let Some(&s) = samples.get(start + ch) {
                    sum += s;
                }
            }
            mono_f32.push(sum / channels as f32);
        }
    }

    if mono_f32.is_empty() {
        return Err("Decoded audio contains zero samples".to_string());
    }

    let resampled = resample_linear(&mono_f32, source_rate, TARGET_SAMPLE_RATE);
    let pcm_i16: Vec<i16> = resampled
        .into_iter()
        .map(|s| (s.clamp(-1.0, 1.0) * 32767.0) as i16)
        .collect();

    Ok((pcm_i16, source_rate))
}

fn resample_linear(input: &[f32], src_rate: u32, dst_rate: u32) -> Vec<f32> {
    if src_rate == dst_rate || input.is_empty() {
        return input.to_vec();
    }
    let ratio = src_rate as f64 / dst_rate as f64;
    let out_len = ((input.len() as f64) / ratio).ceil() as usize;
    let mut out = Vec::with_capacity(out_len);
    for i in 0..out_len {
        let src_pos = i as f64 * ratio;
        let idx = src_pos.floor() as usize;
        let frac = (src_pos - idx as f64) as f32;
        let s0 = input[idx.min(input.len() - 1)];
        let s1 = input[(idx + 1).min(input.len() - 1)];
        out.push(s0 + (s1 - s0) * frac);
    }
    out
}

pub fn encode_pcm_to_a18_frames(pcm: &[i16]) -> Result<Vec<u8>, String> {
    let mut encoder =
        A1800Encoder::new(TARGET_BITRATE).map_err(|e| format!("A1800 encoder init failed: {e}"))?;
    let words_per_frame = encoder.encoded_frame_size();
    let mut padded = pcm.to_vec();
    let rem = padded.len() % SAMPLES_PER_FRAME;
    if rem != 0 {
        padded.resize(padded.len() + (SAMPLES_PER_FRAME - rem), 0);
    }

    let mut frame_words = vec![0i16; words_per_frame];
    let mut out_bytes = Vec::with_capacity((padded.len() / SAMPLES_PER_FRAME) * words_per_frame * 2);

    for chunk in padded.chunks_exact(SAMPLES_PER_FRAME) {
        encoder
            .encode_frame(chunk, &mut frame_words)
            .map_err(|e| format!("A1800 encode_frame error: {e}"))?;
        for &w in &frame_words {
            out_bytes.extend_from_slice(&w.to_le_bytes());
        }
    }

    // Furby Connect AMF tracks expect audio payload length to be a multiple of 8 bytes.
    while out_bytes.len() % 8 != 0 {
        out_bytes.push(0);
    }

    Ok(out_bytes)
}

#[tauri::command]
pub fn preview_audio_conversion(input_path: String) -> Result<AudioConversionResult, String> {
    let track = encode_audio_file_to_a18_track(&input_path)?;
    let audio_bytes = track.len().saturating_sub(6);
    let bytes_per_frame = (TARGET_BITRATE as usize / 8) / 50; // 40 bytes per 20ms frame at 16kbps
    let frame_count = if bytes_per_frame > 0 {
        audio_bytes / bytes_per_frame
    } else {
        0
    };
    Ok(AudioConversionResult {
        frame_count,
        duration_ms: (frame_count as u64) * 20,
        track_bytes_len: track.len(),
    })
}
