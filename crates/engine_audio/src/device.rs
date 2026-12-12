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
    Device, DeviceId, FromSample, SampleFormat, SizedSample, Stream, StreamConfig,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};
use kira::backend::{Backend, Renderer};
use thiserror::Error;
use tracing::{info, warn};

pub(crate) const DEFAULT_SAMPLE_RATE: u32 = 48_000;
const PROBE_INTERVAL: Duration = Duration::from_millis(500);
const OFFLINE_RETRY_INTERVAL: Duration = Duration::from_secs(2);
const SERVICE_INTERVAL: Duration = Duration::from_millis(20);
const XRUN_REPORT_INTERVAL: Duration = Duration::from_secs(10);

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
    let mut next_xrun_report = last_tick + XRUN_REPORT_INTERVAL;
    // Keep diagnostics across stream changes and report only off the callback.
    let xruns = Arc::new(AtomicU64::new(0));
    let mut outage_warned = false;
    let mut rate = DEFAULT_SAMPLE_RATE;
    let mut discarded = [0.0; DEFAULT_SAMPLE_RATE as usize / 50 * 2];
    while running.load(Ordering::Relaxed) {
        let now = Instant::now();
        if now >= next_xrun_report {
            let count = xruns.swap(0, Ordering::Relaxed);
            if count != 0 {
                info!(count, "audio output xruns");
            }
            next_xrun_report = now + XRUN_REPORT_INTERVAL;
        }
        let failed = output
            .as_ref()
            .is_some_and(|o| o.failed.load(Ordering::Relaxed));
        if failed || now >= next_probe {
            let device = host.default_output_device();
            let id = device.as_ref().and_then(|device| device.id().ok());
            let keep = !failed
                && device.is_some()
                && output.as_ref().is_some_and(|active| active.id == id);
            if !keep {
                // Drop the old stream before changing the shared renderer's rate.
                drop(output.take());
                match device
                    .ok_or(DeviceError::NoDevice)
                    .and_then(|device| connect(&device, id, &renderer, &running, &xruns, &mut rate))
                {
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
}

fn connect(
    device: &Device,
    id: Option<DeviceId>,
    renderer: &Arc<Mutex<Renderer>>,
    running: &Arc<AtomicBool>,
    xruns: &Arc<AtomicU64>,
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

    let failed = Arc::new(AtomicBool::new(false));
    macro_rules! stream_for {
        ($sample:ty) => {
            build_stream::<$sample>(device, config, renderer, running, &failed, xruns)
        };
    }
    let stream = match supported.sample_format() {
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
    xruns: &Arc<AtomicU64>,
) -> Result<Stream, cpal::Error> {
    let channels = config.channels;
    let renderer = Arc::clone(renderer);
    let running = Arc::clone(running);
    let failed = Arc::clone(failed);
    let xruns = Arc::clone(xruns);
    // Scratch is reserved at setup. The CPAL callback never allocates or
    // blocks, including if a driver invokes it while the stream is closing.
    let mut pcm = vec![0.0; usize::from(channels) * 256];
    device.build_output_stream(
        config,
        move |out: &mut [T], _| {
            if running.load(Ordering::Relaxed)
                && let Ok(mut renderer) = renderer.try_lock()
            {
                renderer.on_start_processing();
                for out in out.chunks_mut(pcm.len()) {
                    let samples = out.len() / usize::from(channels) * usize::from(channels);
                    renderer.process(&mut pcm[..samples], channels);
                    for (target, source) in out[..samples].iter_mut().zip(&pcm) {
                        *target = T::from_sample(*source);
                    }
                    out[samples..].fill(T::EQUILIBRIUM);
                }
            } else {
                out.fill(T::EQUILIBRIUM);
            }
        },
        move |error| record_stream_error(error.kind(), &failed, &xruns),
        Some(Duration::from_secs(1)),
    )
}

fn record_stream_error(kind: cpal::ErrorKind, failed: &AtomicBool, xruns: &AtomicU64) {
    match kind {
        cpal::ErrorKind::Xrun => {
            xruns.fetch_add(1, Ordering::Relaxed);
        }
        cpal::ErrorKind::RealtimeDenied | cpal::ErrorKind::DeviceChanged => {}
        _ => failed.store(true, Ordering::Relaxed),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xruns_are_counted_without_requesting_a_reconnect() {
        let failed = AtomicBool::new(false);
        let count = AtomicU64::new(0);
        for kind in [
            cpal::ErrorKind::Xrun,
            cpal::ErrorKind::DeviceChanged,
            cpal::ErrorKind::Xrun,
            cpal::ErrorKind::RealtimeDenied,
        ] {
            record_stream_error(kind, &failed, &count);
        }
        assert!(!failed.load(Ordering::Relaxed));
        assert_eq!(count.swap(0, Ordering::Relaxed), 2);

        record_stream_error(cpal::ErrorKind::Xrun, &failed, &count);
        assert_eq!(count.swap(0, Ordering::Relaxed), 1);
        record_stream_error(cpal::ErrorKind::DeviceNotAvailable, &failed, &count);
        assert!(failed.load(Ordering::Relaxed));
        assert_eq!(count.load(Ordering::Relaxed), 0);
    }
}
