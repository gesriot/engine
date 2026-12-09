//! Warm CPU lookups on the same typed handles with the old and new cache hashers.
//! Run: cargo run --locked --release -p engine_render --example cache_lookup

#[path = "../src/cache/handle_hash.rs"]
mod handle_hash;

use std::{collections::HashMap, hash::BuildHasher, hint::black_box, time::Instant};

use anyhow::Result;
use engine_assets::{AssetStorage, Handle};
use handle_hash::HandleBuildHasher;

const PROBES: usize = 32_768;
const REPETITIONS: usize = 64;
const SAMPLES: usize = 7;

type CacheValue = [u64; 8];
struct FixtureAsset;

fn lookup<S: BuildHasher>(
    map: &HashMap<Handle<FixtureAsset>, CacheValue, S>,
    probes: &[Handle<FixtureAsset>],
) -> (f64, u64) {
    let start = Instant::now();
    let mut checksum = 0_u64;
    for _ in 0..REPETITIONS {
        for key in black_box(probes) {
            if let Some(value) = map.get(key) {
                checksum = checksum.wrapping_add(value[0]);
            }
        }
    }
    let nanos_per_lookup =
        start.elapsed().as_secs_f64() * 1e9 / (probes.len() * REPETITIONS) as f64;
    (nanos_per_lookup, black_box(checksum))
}

fn compare(resident: usize, stale_probes: bool) -> Result<()> {
    let mut storage = AssetStorage::new();
    let old: Vec<_> = (0..resident)
        .map(|_| storage.insert(FixtureAsset))
        .collect::<Result<_, _>>()?;
    for &handle in &old {
        assert!(storage.remove(handle).is_some());
    }
    let live: Vec<_> = (0..resident)
        .map(|_| storage.insert(FixtureAsset))
        .collect::<Result<_, _>>()?;

    let mut baseline = HashMap::with_capacity(resident);
    let mut fast = HashMap::with_capacity_and_hasher(resident, HandleBuildHasher::default());
    for (index, &handle) in live.iter().enumerate() {
        let value = [index as u64 + 1; 8];
        baseline.insert(handle, value);
        fast.insert(handle, value);
    }
    let mut state = 183_u64;
    let probes: Vec<_> = (0..PROBES)
        .map(|index| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            let slot = ((state >> 32) as usize) % resident;
            if stale_probes && index % 32 == 0 {
                old[slot]
            } else {
                live[slot]
            }
        })
        .collect();
    let hits = probes
        .iter()
        .filter(|key| baseline.contains_key(key))
        .count();
    assert_eq!(
        hits,
        probes.iter().filter(|key| fast.contains_key(key)).count()
    );
    assert_eq!(
        hits,
        if stale_probes {
            PROBES - PROBES / 32
        } else {
            PROBES
        }
    );
    let (_, reference_checksum) = lookup(&baseline, &probes);
    assert_eq!(lookup(&fast, &probes).1, reference_checksum);

    // Alternate sample order so CPU frequency and scheduler noise do not
    // always affect the same map, then compare medians.
    let mut baseline_samples = [0.0; SAMPLES];
    let mut fast_samples = [0.0; SAMPLES];
    for sample in 0..SAMPLES {
        let (old, new) = if sample % 2 == 0 {
            (lookup(&baseline, &probes), lookup(&fast, &probes))
        } else {
            let new = lookup(&fast, &probes);
            (lookup(&baseline, &probes), new)
        };
        assert_eq!(old.1, reference_checksum);
        assert_eq!(new.1, reference_checksum);
        baseline_samples[sample] = old.0;
        fast_samples[sample] = new.0;
    }
    baseline_samples.sort_by(f64::total_cmp);
    fast_samples.sort_by(f64::total_cmp);
    let baseline_median = baseline_samples[SAMPLES / 2];
    let fast_median = fast_samples[SAMPLES / 2];
    println!(
        "{resident:>4} resident keys; {hits}/{PROBES} hits per pass; median {baseline_median:.2} -> {fast_median:.2} ns/lookup ({:.2}x)",
        baseline_median / fast_median,
    );
    Ok(())
}

fn main() -> Result<()> {
    compare(2, false)?;
    compare(2_048, true)
}
