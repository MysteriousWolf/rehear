use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use symphonia::core::audio::{AudioBufferRef, Signal};
use symphonia::core::codecs::DecoderOptions;
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;
use thiserror::Error;
use tracing::{debug, info, warn};

/// One waveform peak covers this many interleaved samples.
pub const PEAK_WINDOW: usize = 512;

#[derive(Debug, Error)]
pub enum DecodeError {
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
    #[error("symphonia error: {0}")]
    Symphonia(#[from] SymphoniaError),
    #[error("no audio track found in file")]
    NoAudioTrack,
    #[error("codec not supported")]
    UnsupportedCodec,
}

pub struct DecodedAudio {
    /// Interleaved f32 PCM, layout: [L0, R0, L1, R1, ...]
    pub samples: Arc<Vec<f32>>,
    /// Mono mixdown used for high-detail waveform rendering.
    pub waveform_samples: Arc<Vec<f32>>,
    pub sample_rate: u32,
    pub channels: u16,
    pub duration: Duration,
    /// Waveform peaks: one (min, max) pair per PEAK_WINDOW interleaved samples.
    pub peaks: Vec<(f32, f32)>,
}

pub fn decode_file(path: &Path) -> Result<DecodedAudio, DecodeError> {
    info!(path = %path.display(), "opening audio file");

    let file = std::fs::File::open(path)?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());

    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }

    let probed = symphonia::default::get_probe().format(
        &hint,
        mss,
        &FormatOptions::default(),
        &MetadataOptions::default(),
    )?;

    let mut format = probed.format;

    let track = format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != symphonia::core::codecs::CODEC_TYPE_NULL)
        .ok_or(DecodeError::NoAudioTrack)?;

    let track_id = track.id;
    let codec_params = track.codec_params.clone();

    let sample_rate = codec_params.sample_rate.unwrap_or(44100);
    let channels = codec_params.channels.map(|c| c.count() as u16).unwrap_or(2);

    debug!(
        codec = ?codec_params.codec,
        sample_rate,
        channels,
        "decode starting"
    );

    let mut decoder = symphonia::default::get_codecs()
        .make(&codec_params, &DecoderOptions::default())
        .map_err(|_| DecodeError::UnsupportedCodec)?;

    let mut samples: Vec<f32> = Vec::new();

    loop {
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(SymphoniaError::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                break;
            }
            Err(SymphoniaError::ResetRequired) => {
                warn!("decoder reset required mid-stream");
                decoder.reset();
                continue;
            }
            Err(e) => return Err(e.into()),
        };

        if packet.track_id() != track_id {
            continue;
        }

        match decoder.decode(&packet) {
            Ok(buf) => append_samples(&buf, &mut samples),
            Err(SymphoniaError::DecodeError(e)) => {
                warn!(err = %e, "skipping malformed packet");
                continue;
            }
            Err(e) => return Err(e.into()),
        }
    }

    let total_frames = samples.len() / channels as usize;
    let duration = Duration::from_secs_f64(total_frames as f64 / sample_rate as f64);
    let peaks = compute_peaks(&samples);
    let waveform_samples = compute_waveform_samples(&samples, channels as usize);

    info!(
        sample_rate,
        channels,
        duration_secs = duration.as_secs_f64(),
        total_samples = samples.len(),
        "decode complete"
    );

    Ok(DecodedAudio {
        samples: Arc::new(samples),
        waveform_samples: Arc::new(waveform_samples),
        sample_rate,
        channels,
        duration,
        peaks,
    })
}

fn append_samples(buf: &AudioBufferRef<'_>, out: &mut Vec<f32>) {
    use symphonia::core::audio::AudioBufferRef::*;
    use symphonia::core::conv::IntoSample;

    macro_rules! push {
        ($b:expr) => {{
            let frames = $b.frames();
            let ch = $b.spec().channels.count();
            for frame in 0..frames {
                for c in 0..ch {
                    let s: f32 = $b.chan(c)[frame].into_sample();
                    out.push(s);
                }
            }
        }};
    }

    match buf {
        U8(b) => push!(b),
        U16(b) => push!(b),
        U24(b) => push!(b),
        U32(b) => push!(b),
        S8(b) => push!(b),
        S16(b) => push!(b),
        S24(b) => push!(b),
        S32(b) => push!(b),
        F32(b) => push!(b),
        F64(b) => push!(b),
    }
}

fn compute_peaks(samples: &[f32]) -> Vec<(f32, f32)> {
    samples
        .chunks(PEAK_WINDOW)
        .map(|chunk| {
            let mut mn = f32::MAX;
            let mut mx = f32::MIN;
            for &s in chunk {
                if s < mn {
                    mn = s;
                }
                if s > mx {
                    mx = s;
                }
            }
            (mn, mx)
        })
        .collect()
}

fn compute_waveform_samples(samples: &[f32], channels: usize) -> Vec<f32> {
    if channels <= 1 {
        return samples.to_vec();
    }

    samples
        .chunks_exact(channels)
        .map(|frame| frame.iter().copied().sum::<f32>() / channels as f32)
        .collect()
}
