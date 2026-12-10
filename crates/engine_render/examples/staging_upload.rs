//! Headless A/B for the actual frame-packing and GPU upload paths.
//!
//! Run with `cargo run --locked --release -p engine_render --example staging_upload`.
//! Select a backend through WGPU_BACKEND (metal, vulkan, dx12) if necessary.
use std::{
    array,
    hint::black_box,
    sync::mpsc,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use engine_assets::{AlphaMode, AssetServer, MaterialData};
use engine_render::{PackingCandidate, PackingFixture, initialize_culling_workers};
use glam::{Mat4, Quat, Vec3};

const ROWS: usize = 50_000;
const PAIRS: usize = 61;
const WARMUP_PAIRS: usize = 12;
const COPIES: [u64; 3] = [
    (ROWS * 96) as u64,
    (ROWS * size_of::<u32>()) as u64,
    (ROWS * size_of::<u32>()) as u64,
];
const TIMEOUT: Duration = Duration::from_secs(15);

fn fixture() -> Result<(AssetServer, Vec<PackingCandidate>)> {
    let mut assets = AssetServer::new()?;
    let mesh = assets.mesh_handle(&"builtin://cube".parse()?)?;
    let a = assets.material_handle(&"builtin://default_material".parse()?)?;
    let b = assets.add_material(
        "metrics/upload_alt.ron".parse()?,
        MaterialData {
            alpha_mode: AlphaMode::Mask { cutoff: 0.5 },
            ..MaterialData::default()
        },
    )?;
    let candidates = (0..ROWS)
        .map(|i| PackingCandidate {
            mesh,
            material: if i.is_multiple_of(2) { a } else { b },
            model: Mat4::from_scale_rotation_translation(
                Vec3::new(
                    if i.is_multiple_of(19) { -0.57 } else { 0.57 },
                    0.32 + (i % 5) as f32 * 0.08,
                    0.57,
                ),
                Quat::from_rotation_y((i % 31) as f32 * 0.01),
                Vec3::new((i % 298) as f32, 0.3, (i / 298) as f32),
            ),
            camera_visible: true,
            shadow_visible: true,
        })
        .collect();
    Ok((assets, candidates))
}

fn parity_snapshot(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    buffers: &[wgpu::Buffer; 3],
    readback: &wgpu::Buffer,
) -> Result<Vec<u8>> {
    let mut encoder = device.create_command_encoder(&Default::default());
    let mut cursor = 0;
    for (buffer, bytes) in buffers.iter().zip(COPIES) {
        encoder.copy_buffer_to_buffer(buffer, 0, readback, cursor, bytes);
        cursor += bytes;
    }
    let submission = queue.submit([encoder.finish()]);
    let slice = readback.slice(..);
    let (sender, receiver) = mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |result| {
        let _ = sender.send(result);
    });
    device.poll(wgpu::PollType::Wait {
        submission_index: Some(submission),
        timeout: Some(TIMEOUT),
    })?;
    receiver.recv_timeout(TIMEOUT)??;
    let bytes = slice.get_mapped_range()?.to_vec();
    readback.unmap();
    Ok(bytes)
}

fn main() -> Result<()> {
    initialize_culling_workers()?;
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter = pollster::block_on(instance.request_adapter(&Default::default()))
        .context("requesting a headless graphics adapter")?;
    let info = adapter.get_info();
    println!(
        "Adapter: {} {:?}; {} {}",
        info.name, info.backend, info.driver, info.driver_info
    );
    let (device, queue) = pollster::block_on(adapter.request_device(&Default::default()))
        .context("requesting the graphics device and queue")?;
    let buffers = COPIES.map(|size| {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("packing A/B target"),
            size,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        })
    });
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("packing A/B byte parity readback"),
        size: COPIES.iter().sum(),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let (assets, candidates) = fixture()?;
    let mut variants = [PackingFixture::default(), PackingFixture::staged()];
    let output = [&buffers[0], &buffers[1], &buffers[2]];
    let first = variants[0].upload_frame(&assets, &candidates, &queue, output, false)?;
    let buffered = parity_snapshot(&device, &queue, &buffers, &readback)?;
    let second = variants[1].upload_frame(&assets, &candidates, &queue, output, true)?;
    let staged = parity_snapshot(&device, &queue, &buffers, &readback)?;
    ensure!(
        first == second && first.objects == ROWS,
        "row counts differ"
    );
    ensure!(buffered == staged, "GPU readback bytes differ");

    println!(
        "{ROWS} object rows, {} bytes including camera and shadow indices; {PAIRS} pairs after {WARMUP_PAIRS} warmup; {} Rayon workers",
        COPIES.iter().sum::<u64>(),
        rayon::current_num_threads(),
    );
    println!("Device readback: all three buffers are byte-identical");
    let mut timings = [[[0.0_f64; PAIRS]; 2]; 2];
    for pair in 0..WARMUP_PAIRS + PAIRS {
        let order = if pair.is_multiple_of(2) {
            [0, 1]
        } else {
            [1, 0]
        };
        for variant in order {
            let start = Instant::now();
            let sample = variants[variant].upload_frame(
                black_box(&assets),
                black_box(&candidates),
                &queue,
                output,
                variant == 1,
            )?;
            let encode = start.elapsed().as_secs_f64() * 1e3;
            let submission = queue.submit([]);
            device.poll(wgpu::PollType::Wait {
                submission_index: Some(submission),
                timeout: Some(TIMEOUT),
            })?;
            let complete = start.elapsed().as_secs_f64() * 1e3;
            ensure!(black_box(sample) == first, "packing counts changed");
            if pair >= WARMUP_PAIRS {
                timings[0][variant][pair - WARMUP_PAIRS] = encode;
                timings[1][variant][pair - WARMUP_PAIRS] = complete;
            }
        }
    }
    for (label, times) in [
        ("pack + queue write", timings[0]),
        ("pack + queue write + submit/wait", timings[1]),
    ] {
        let [buffered, staged] = times;
        let wins = buffered
            .iter()
            .zip(staged)
            .filter(|(a, b)| **a > *b)
            .count();
        let mut ratios: [f64; PAIRS] = array::from_fn(|i| staged[i] / buffered[i]);
        ratios.sort_unstable_by(f64::total_cmp);
        let median = |mut values: [f64; PAIRS]| {
            values.sort_unstable_by(f64::total_cmp);
            values[PAIRS / 2]
        };
        println!(
            "{label}: Vec + write_buffer {:.3} ms | Rayon + direct staging {:.3} ms | paired median staged/Vec {:.3} ({wins}/{PAIRS} faster)",
            median(buffered),
            median(staged),
            ratios[PAIRS / 2],
        );
    }
    Ok(())
}
