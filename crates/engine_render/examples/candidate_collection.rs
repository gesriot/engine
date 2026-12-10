//! Paired collection benchmark without swapchain, rendering or scene animation.
//! RAYON_NUM_THREADS=9 cargo run --locked --release -p engine_render --example candidate_collection

use std::{hint::black_box, time::Instant};

use engine_render::{CandidateCollectionFixture, initialize_culling_workers};

fn main() -> anyhow::Result<()> {
    const COUNT: usize = 50_000;
    const PAIRS: usize = 101;
    const FRAMES: usize = 8;
    initialize_culling_workers()?;
    let mut serial = CandidateCollectionFixture::new(COUNT)?;
    let mut parallel = CandidateCollectionFixture::new(COUNT)?;
    for _ in 0..24 {
        assert_eq!(serial.frame(false), parallel.frame(true));
    }
    let measure = |fixture: &mut CandidateCollectionFixture, use_parallel| {
        let start = Instant::now();
        for _ in 0..FRAMES {
            black_box(fixture.frame(use_parallel));
        }
        start.elapsed().as_secs_f64() * 1e3 / FRAMES as f64
    };
    let mut results = [(0.0, 0.0); PAIRS];
    for (i, result) in results.iter_mut().enumerate() {
        *result = if i % 2 == 0 {
            (measure(&mut serial, false), measure(&mut parallel, true))
        } else {
            let parallel_ms = measure(&mut parallel, true);
            (measure(&mut serial, false), parallel_ms)
        };
    }
    let median = |mut samples: [f64; PAIRS]| {
        samples.sort_unstable_by(f64::total_cmp);
        samples[PAIRS / 2]
    };
    let serial_ms = median(results.map(|(a, _)| a));
    let parallel_ms = median(results.map(|(_, b)| b));
    let ratio = median(results.map(|(a, b)| b / a));
    let wins = results.iter().filter(|(a, b)| b < a).count();
    println!("{COUNT} instances, {PAIRS} alternating pairs × {FRAMES} frames");
    println!("11c serial {serial_ms:.3} ms, 11d Rayon {parallel_ms:.3} ms");
    println!("median paired ratio {ratio:.3}, Rayon faster in {wins}/{PAIRS} pairs");
    Ok(())
}
