use std::{
    io,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread::{self, Thread},
    time::{Duration, Instant},
};

use cpal::{
    BufferSize, Device, DeviceId, FromSample, SampleFormat, SizedSample, Stream, StreamConfig,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};
use kira::backend::{Backend, Renderer};
use thiserror::Error;
use tracing::{info, warn};

pub(crate) const DEFAULT_SAMPLE_RATE: u32 = 48_000;
const PROBE_INTERVAL: Duration = Duration::from_millis(500);
const OFFLINE_RETRY_INTERVAL: Duration = Duration::from_secs(2);
const SERVICE_INTERVAL: Duration = Duration::from_millis(20);
const HEALTH_REPORT_INTERVAL: Duration = Duration::from_secs(10);
// WASAPI's own default queue is about 22 ms, two 10 ms periods. A driver or a
// busy core can delay the audio thread longer than that, which is heard as a
// crackle. This is still well below the delay noticeable for a click or a step.
const WASAPI_QUEUE_MS: u32 = 60;

/// Kira 0.12.6's CPAL backend unwraps failed reopen attempts, cannot recover
/// from its idle state, and disables default-device migration on macOS.
/// Keep the Kira renderer but own CPAL's device/stream on a worker. In
/// particular, probing and opening devices never block the simulation.
#[derive(Default)]
pub(crate) struct NativeBackend {
    worker: Option<(Thread, Arc<AtomicBool>)>,
}

impl Backend for NativeBackend {
    type Settings = ();
    type Error = io::Error;

    fn setup(_: (), _: usize) -> Result<(Self, u32), Self::Error> {
        Ok((Self::default(), DEFAULT_SAMPLE_RATE))
    }

    fn start(&mut self, renderer: Renderer) -> Result<(), Self::Error> {
        let running = Arc::new(AtomicBool::new(true));
        let worker_running = Arc::clone(&running);
        let worker = thread::Builder::new()
            .name("engine-audio-device".into())
            .spawn(move || service_devices(Arc::new(Mutex::new(renderer)), worker_running))?;
        self.worker = Some((worker.thread().clone(), running));
        Ok(())
    }
}

impl Drop for NativeBackend {
    fn drop(&mut self) {
        if let Some((worker, running)) = self.worker.take() {
            running.store(false, Ordering::Relaxed);
            worker.unpark();
        }
    }
}

#[derive(Default)]
struct StreamHealth {
    xruns: AtomicU64,
    late_mix: AtomicU64,
    callback_gaps: AtomicU64,
    silent_buffers: AtomicU64,
    realtime_denied: AtomicU64,
    device_changes: AtomicU64,
}

impl StreamHealth {
    fn report(&self) {
        let xruns = self.xruns.swap(0, Ordering::Relaxed);
        let late_mix = self.late_mix.swap(0, Ordering::Relaxed);
        let callback_gaps = self.callback_gaps.swap(0, Ordering::Relaxed);
        let silent_buffers = self.silent_buffers.swap(0, Ordering::Relaxed);
        let realtime_denied = self.realtime_denied.swap(0, Ordering::Relaxed);
        let device_changes = self.device_changes.swap(0, Ordering::Relaxed);
        if xruns | late_mix | callback_gaps | silent_buffers | realtime_denied | device_changes != 0
        {
            info!(
                xruns,
                late_mix,
                callback_gaps,
                silent_buffers,
                realtime_denied,
                device_changes,
                "audio output health"
            );
        }
    }
}

struct Output {
    _stream: Stream,
    id: Option<DeviceId>,
    failed: Arc<AtomicBool>,
}

#[derive(Debug, Error)]
enum DeviceError {
    #[error("no default output device")]
    NoDevice,
    #[error("unsupported output sample format {0}")]
    Unsupported(SampleFormat),
    #[error("invalid output configuration")]
    InvalidConfig,
    #[error("audio renderer is unavailable")]
    Renderer,
    #[error(transparent)]
    Cpal(#[from] cpal::Error),
}

fn service_devices(renderer: Arc<Mutex<Renderer>>, running: Arc<AtomicBool>) {
    // The host/stream stay on this worker even on platforms where they are not Send.
    let host = cpal::default_host();
    let mut output: Option<Output> = None;
    let mut last_tick = Instant::now();
    let mut next_probe = last_tick;
    let mut next_health_report = last_tick + HEALTH_REPORT_INTERVAL;
    // Keep diagnostics across stream changes and report only off the callback.
    let health = Arc::new(StreamHealth::default());
    let mut outage_warned = false;
    let mut rate = DEFAULT_SAMPLE_RATE;
    let mut discarded = [0.0; DEFAULT_SAMPLE_RATE as usize / 50 * 2];
    while running.load(Ordering::Relaxed) {
        let now = Instant::now();
        if now >= next_health_report {
            health.report();
            next_health_report = now + HEALTH_REPORT_INTERVAL;
        }
        let failed = output
            .as_ref()
            .is_some_and(|o| o.failed.load(Ordering::Relaxed));
        // CPAL uses a DefaultOutput AudioUnit on macOS, with its own device
        // change listener and automatic rerouting. Reopening on a changed
        // device ID would throw away queued audio on an otherwise live stream.
        if should_probe(
            cfg!(target_os = "macos"),
            output.is_some(),
            failed,
            now >= next_probe,
        ) {
            let device = host.default_output_device();
            let id = device.as_ref().and_then(|device| device.id().ok());
            let keep = !failed
                && device.is_some()
                && output.as_ref().is_some_and(|active| active.id == id);
            if !keep {
                // Drop the old stream before changing the shared renderer's rate.
                if output.is_some() {
                    info!(stream_failed = failed, "reopening audio output");
                }
                drop(output.take());
                match device.ok_or(DeviceError::NoDevice).and_then(|device| {
                    connect(&device, id, &renderer, &running, &health, &mut rate)
                }) {
                    Ok(opened) => {
                        output = Some(opened);
                        outage_warned = false;
                    }
                    Err(error) if !outage_warned => {
                        warn!(%error, "audio output unavailable; continuing without sound");
                        outage_warned = true;
                    }
                    Err(_) => {}
                }
            }
            next_probe = now
                + if output.is_some() {
                    PROBE_INTERVAL
                } else {
                    OFFLINE_RETRY_INTERVAL
                };
        }
        if output.is_none() {
            // Drain commands, expire one-shots and advance music when disconnected.
            // Limit the catch-up to a single service interval after a slow OS call.
            let elapsed = now.duration_since(last_tick).min(SERVICE_INTERVAL);
            let mut frames = (elapsed.as_secs_f64() * f64::from(rate)) as usize;
            if let Ok(mut renderer) = renderer.lock() {
                renderer.on_start_processing();
                while frames != 0 {
                    let count = frames.min(discarded.len() / 2);
                    renderer.process(&mut discarded[..count * 2], 2);
                    frames -= count;
                }
            }
        }
        last_tick = now;
        thread::park_timeout(SERVICE_INTERVAL);
    }
    drop(output);
    health.report();
}

fn should_probe(coreaudio: bool, connected: bool, failed: bool, due: bool) -> bool {
    failed || (due && !(coreaudio && connected))
}

fn requested_buffer(wasapi: bool, rate: u32, queue_ms: u32) -> BufferSize {
    // CoreAudio's fixed request affects the whole device, not this stream.
    // In WASAPI shared mode this sets the queue depth, not the callback period.
    // CPAL may report the period as a singleton range, so do not clamp to it.
    if wasapi {
        BufferSize::Fixed((u64::from(rate) * u64::from(queue_ms)).div_ceil(1000) as u32)
    } else {
        BufferSize::Default
    }
}

/// `ENGINE_AUDIO_QUEUE_MS` compares queue depths on one machine without a rebuild.
fn queue_ms() -> u32 {
    std::env::var("ENGINE_AUDIO_QUEUE_MS")
        .ok()
        .and_then(|value| value.parse().ok())
        .filter(|ms| (10..=500).contains(ms))
        .unwrap_or(WASAPI_QUEUE_MS)
}

fn start_with_buffer<T, E>(
    preferred: BufferSize,
    mut start: impl FnMut(BufferSize) -> Result<T, E>,
    on_fallback: impl FnOnce(E),
) -> Result<(T, BufferSize), E> {
    match start(preferred) {
        Ok(stream) => Ok((stream, preferred)),
        Err(error) if preferred != BufferSize::Default => {
            on_fallback(error);
            start(BufferSize::Default).map(|stream| (stream, BufferSize::Default))
        }
        Err(error) => Err(error),
    }
}

fn connect(
    device: &Device,
    id: Option<DeviceId>,
    renderer: &Arc<Mutex<Renderer>>,
    running: &Arc<AtomicBool>,
    health: &Arc<StreamHealth>,
    rate: &mut u32,
) -> Result<Output, DeviceError> {
    let supported = device.default_output_config()?;
    let config = supported.config();
    if config.channels == 0 || config.sample_rate == 0 {
        return Err(DeviceError::InvalidConfig);
    }
    if config.sample_rate != *rate {
        renderer
            .lock()
            .map_err(|_| DeviceError::Renderer)?
            .on_change_sample_rate(config.sample_rate);
        *rate = config.sample_rate;
    }

    let sample_format = supported.sample_format();
    let preferred = requested_buffer(cfg!(windows), config.sample_rate, queue_ms());
    let failed = Arc::new(AtomicBool::new(false));
    let (stream, buffer_size) = start_with_buffer(
        preferred,
        |buffer_size| {
            let mut config = config;
            config.buffer_size = buffer_size;
            failed.store(false, Ordering::Relaxed);
            macro_rules! stream_for {
                ($sample:ty) => {
                    build_stream::<$sample>(device, config, renderer, running, &failed, health)
                };
            }
            let stream = match sample_format {
                SampleFormat::F32 => stream_for!(f32),
                SampleFormat::F64 => stream_for!(f64),
                SampleFormat::I8 => stream_for!(i8),
                SampleFormat::I16 => stream_for!(i16),
                SampleFormat::I24 => stream_for!(cpal::I24),
                SampleFormat::I32 => stream_for!(i32),
                SampleFormat::I64 => stream_for!(i64),
                SampleFormat::U8 => stream_for!(u8),
                SampleFormat::U16 => stream_for!(u16),
                SampleFormat::U24 => stream_for!(cpal::U24),
                SampleFormat::U32 => stream_for!(u32),
                SampleFormat::U64 => stream_for!(u64),
                unexpected => return Err(DeviceError::Unsupported(unexpected)),
            }?;
            stream.play()?;
            Ok(stream)
        },
        |error| info!(%error, ?preferred, "audio buffer request rejected; trying device default"),
    )?;
    info!(
        sample_rate = config.sample_rate,
        channels = config.channels,
        ?sample_format,
        requested_buffer = ?buffer_size,
        reported_callback_frames = stream.buffer_size().ok(),
        "audio output connected"
    );
    Ok(Output {
        _stream: stream,
        id,
        failed,
    })
}

fn build_stream<T: SizedSample + FromSample<f32>>(
    device: &Device,
    config: StreamConfig,
    renderer: &Arc<Mutex<Renderer>>,
    running: &Arc<AtomicBool>,
    failed: &Arc<AtomicBool>,
    health: &Arc<StreamHealth>,
) -> Result<Stream, cpal::Error> {
    let channels = config.channels;
    let renderer = Arc::clone(renderer);
    let running = Arc::clone(running);
    let failed = Arc::clone(failed);
    let report = Arc::clone(health);
    let mix_health = Arc::clone(health);
    let seconds_per_frame = f64::from(config.sample_rate).recip();
    // Scratch is reserved at setup. The CPAL callback never allocates or
    // blocks, including if a driver invokes it while the stream is closing.
    let mut pcm = vec![0.0; usize::from(channels) * 256];
    let mut previous_callback: Option<(Instant, usize)> = None;
    device.build_output_stream(
        config,
        move |out: &mut [T], _| {
            if !running.load(Ordering::Relaxed) {
                out.fill(T::EQUILIBRIUM);
                return;
            }
            let started = Instant::now();
            let frames = out.len() / usize::from(channels);
            if frames != 0
                && let Some((previous, previous_frames)) =
                    previous_callback.replace((started, frames))
                && started.duration_since(previous).as_secs_f64()
                    > 2.0 * frames.max(previous_frames) as f64 * seconds_per_frame
            {
                // A diagnostic, not proof of an underrun; CPAL may batch
                // writes and WASAPI may have queued frames left to play.
                mix_health.callback_gaps.fetch_add(1, Ordering::Relaxed);
            }
            if let Ok(mut renderer) = renderer.try_lock() {
                renderer.on_start_processing();
                for out in out.chunks_mut(pcm.len()) {
                    let samples = out.len() / usize::from(channels) * usize::from(channels);
                    renderer.process(&mut pcm[..samples], channels);
                    for (target, source) in out[..samples].iter_mut().zip(&pcm) {
                        *target = T::from_sample(*source);
                    }
                    out[samples..].fill(T::EQUILIBRIUM);
                }
                if frames != 0
                    && started.elapsed().as_secs_f64() > frames as f64 * seconds_per_frame
                {
                    mix_health.late_mix.fetch_add(1, Ordering::Relaxed);
                }
            } else {
                out.fill(T::EQUILIBRIUM);
                mix_health.silent_buffers.fetch_add(1, Ordering::Relaxed);
            }
        },
        move |error| record_stream_error(error.kind(), &failed, &report),
        Some(Duration::from_secs(1)),
    )
}

fn record_stream_error(kind: cpal::ErrorKind, failed: &AtomicBool, health: &StreamHealth) {
    match kind {
        cpal::ErrorKind::Xrun => {
            health.xruns.fetch_add(1, Ordering::Relaxed);
        }
        cpal::ErrorKind::RealtimeDenied => {
            health.realtime_denied.fetch_add(1, Ordering::Relaxed);
        }
        cpal::ErrorKind::DeviceChanged => {
            health.device_changes.fetch_add(1, Ordering::Relaxed);
        }
        _ => failed.store(true, Ordering::Relaxed),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xruns_are_counted_without_requesting_a_reconnect() {
        let failed = AtomicBool::new(false);
        let health = StreamHealth::default();
        for kind in [
            cpal::ErrorKind::Xrun,
            cpal::ErrorKind::DeviceChanged,
            cpal::ErrorKind::Xrun,
            cpal::ErrorKind::RealtimeDenied,
        ] {
            record_stream_error(kind, &failed, &health);
        }
        assert!(!failed.load(Ordering::Relaxed));
        assert_eq!(health.xruns.swap(0, Ordering::Relaxed), 2);
        assert_eq!(health.device_changes.load(Ordering::Relaxed), 1);
        assert_eq!(health.realtime_denied.load(Ordering::Relaxed), 1);

        record_stream_error(cpal::ErrorKind::Xrun, &failed, &health);
        assert_eq!(health.xruns.swap(0, Ordering::Relaxed), 1);
        record_stream_error(cpal::ErrorKind::DeviceNotAvailable, &failed, &health);
        assert!(failed.load(Ordering::Relaxed));
        assert_eq!(health.xruns.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn wasapi_queue_is_well_above_the_two_period_default() {
        assert_eq!(requested_buffer(true, 48_000, 60), BufferSize::Fixed(2880));
        assert_eq!(requested_buffer(true, 44_100, 60), BufferSize::Fixed(2646));
        assert_eq!(requested_buffer(false, 48_000, 60), BufferSize::Default);
    }

    #[test]
    fn rejected_buffer_request_retries_with_the_device_default_once() {
        use std::cell::Cell;
        let requests = Cell::new(0);
        let fallbacks = Cell::new(0);
        let selected = start_with_buffer(
            BufferSize::Fixed(1200),
            |size| {
                requests.set(requests.get() + 1);
                match size {
                    BufferSize::Fixed(_) => Err("device rejects fixed buffer"),
                    BufferSize::Default => Ok("running"),
                }
            },
            |_| fallbacks.set(fallbacks.get() + 1),
        );
        assert_eq!(selected, Ok(("running", BufferSize::Default)));
        assert_eq!(requests.get(), 2);
        assert_eq!(fallbacks.get(), 1);
    }

    #[test]
    fn coreaudio_keeps_a_healthy_stream_and_reopens_a_failed_stream() {
        assert!(!should_probe(true, true, false, true));
        assert!(should_probe(true, true, true, false));
        assert!(should_probe(true, false, false, true));
        assert!(!should_probe(true, false, false, false));
        assert!(should_probe(false, true, false, true));
    }
}
