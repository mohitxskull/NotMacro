//! cpal output-device discovery, stream setup, and sample-format dispatch.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::Arc;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{Device, FromSample, Sample, SampleFormat, Stream, StreamConfig, SupportedStreamConfig};

use super::bus::SharedBusGains;
use super::synth::SynthEngine;
use super::AudioEvent;

/// Convert one generated `f32` sample into the device's sample type.
#[inline]
fn write_sample<T: Sample + FromSample<f32>>(dst: &mut T, value: f32) {
    *dst = T::from_sample(value.clamp(-1.0, 1.0));
}

/// Pick a usable output configuration, preferring stereo at the highest sample
/// rate the device advertises. Falls back to the default config.
fn choose_config(device: &Device) -> Option<SupportedStreamConfig> {
    let mut best: Option<SupportedStreamConfig> = None;
    if let Ok(ranges) = device.supported_output_configs() {
        for range in ranges {
            let candidate = range.with_max_sample_rate();
            let prefer = match &best {
                None => true,
                Some(current) => {
                    let candidate_stereo = candidate.channels() >= 2;
                    let current_stereo = current.channels() >= 2;
                    if candidate_stereo != current_stereo {
                        candidate_stereo
                    } else {
                        candidate.sample_rate() > current.sample_rate()
                    }
                }
            };
            if prefer {
                best = Some(candidate);
            }
        }
    }
    if best.is_none() {
        best = device.default_output_config().ok();
    }
    best
}

/// Handles shared between the game thread and the audio callback.
struct StreamShared {
    rx: Receiver<AudioEvent>,
    listener_x: Arc<AtomicU32>,
    listener_y: Arc<AtomicU32>,
    bus_gains: Arc<SharedBusGains>,
    ambience: Arc<AtomicU32>,
}

/// Build an output stream for the device's sample format.
///
/// The `build!` arm that runs owns `rx`, `engine`, and the listener atomics and
/// moves them into the callback closure. Each callback drains events, renders
/// frames and writes samples. It is wrapped in `catch_unwind`: a panic in the
/// real-time callback must never unwind into cpal or across an FFI boundary, so
/// on panic the callback goes silent for that block instead.
fn build_stream_for_format(
    device: &Device,
    config: StreamConfig,
    sample_format: SampleFormat,
    shared: StreamShared,
) -> Option<Stream> {
    let StreamShared {
        rx,
        listener_x,
        listener_y,
        bus_gains,
        ambience,
    } = shared;
    macro_rules! build {
        ($sample:ty) => {{
            let channels = (config.channels as usize).max(1);
            let sample_rate = config.sample_rate as f32;
            let mut engine = SynthEngine::new(sample_rate, channels, bus_gains, ambience);
            device
                .build_output_stream::<$sample, _, _>(
                    config,
                    move |data: &mut [$sample], _: &cpal::OutputCallbackInfo| {
                        // AssertUnwindSafe is acceptable: the synth state is
                        // reset/rebuilt per voice and the buffer is overwritten
                        // with silence below on the error path.
                        let rendered =
                            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                let lx = f32::from_bits(listener_x.load(Ordering::Relaxed));
                                let ly = f32::from_bits(listener_y.load(Ordering::Relaxed));
                                engine.drain_events(&rx, lx, ly);
                                // Cache per-voice spatial and bus gains once for
                                // the whole callback block, not once per sample.
                                engine.begin_block(lx, ly);
                                for frame in data.chunks_mut(channels) {
                                    let (left, right) = engine.render_frame();
                                    if let Some(sample) = frame.get_mut(0) {
                                        write_sample(sample, left);
                                    }
                                    if channels >= 2 {
                                        if let Some(sample) = frame.get_mut(1) {
                                            write_sample(sample, right);
                                        }
                                        // Extra channels get a centred fold-down.
                                        for sample in frame.iter_mut().skip(2) {
                                            write_sample(sample, (left + right) * 0.5);
                                        }
                                    }
                                }
                            }));
                        if rendered.is_err() {
                            // A panic in the audio thread would otherwise kill
                            // the stream or abort across FFI. Output silence.
                            for sample in data.iter_mut() {
                                *sample = <$sample as cpal::Sample>::EQUILIBRIUM;
                            }
                        }
                    },
                    |_err| {
                        // No logging here: the error callback can run on the
                        // audio thread, where allocation and locking are not
                        // real-time safe.
                    },
                    None,
                )
                .ok()
        }};
    }

    match sample_format {
        SampleFormat::I8 => build!(i8),
        SampleFormat::I16 => build!(i16),
        SampleFormat::I24 => build!(cpal::I24),
        SampleFormat::I32 => build!(i32),
        SampleFormat::I64 => build!(i64),
        SampleFormat::U8 => build!(u8),
        SampleFormat::U16 => build!(u16),
        SampleFormat::U24 => build!(cpal::U24),
        SampleFormat::U32 => build!(u32),
        SampleFormat::U64 => build!(u64),
        SampleFormat::F32 => build!(f32),
        SampleFormat::F64 => build!(f64),
        // DSD and any future/non-PCM formats are not supported for synthesis.
        _ => None,
    }
}

/// Set up and start the output stream. `None` means "audio silently disabled".
pub(super) fn try_build_stream(
    rx: Receiver<AudioEvent>,
    listener_x: Arc<AtomicU32>,
    listener_y: Arc<AtomicU32>,
    bus_gains: Arc<SharedBusGains>,
    ambience: Arc<AtomicU32>,
) -> Option<Stream> {
    let host = cpal::default_host();
    let device = host.default_output_device()?;
    let supported = choose_config(&device)?;
    let sample_format = supported.sample_format();
    let stream_config: StreamConfig = supported.config();

    let stream = build_stream_for_format(
        &device,
        stream_config,
        sample_format,
        StreamShared {
            rx,
            listener_x,
            listener_y,
            bus_gains,
            ambience,
        },
    )?;

    // Streams start paused; play() must be called to begin the callback.
    if let Err(err) = stream.play() {
        log::warn!("could not start NotMacro audio stream: {err}");
        return None;
    }
    Some(stream)
}
