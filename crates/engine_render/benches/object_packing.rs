use std::{
    hint::black_box,
    num::NonZeroU32,
    time::{Duration, Instant},
};

use criterion::{BenchmarkId, Criterion, Throughput, criterion_group, criterion_main};
use engine_assets::{AlphaMode, AssetServer, MaterialData};
use engine_render::{PackingCandidate, PackingFixture, PackingSample, PackingSortFixture};
use glam::{Mat4, Quat, Vec3};

#[path = "support/duplicated_packing.rs"]
mod duplicated_packing;
use duplicated_packing::DuplicatedPacking;

fn fixture(count: usize) -> anyhow::Result<(AssetServer, Vec<PackingCandidate>)> {
    let mut assets = AssetServer::new()?;
    let meshes = [
        assets.mesh_handle(&"builtin://cube".parse()?)?,
        assets.mesh_handle(&"builtin://sphere".parse()?)?,
        assets.mesh_handle(&"builtin://plane".parse()?)?,
    ];
    let materials = (0..24)
        .map(|index| {
            let alpha_mode = match index % 8 {
                6 => AlphaMode::Mask { cutoff: 0.5 },
                7 => AlphaMode::Blend,
                _ => AlphaMode::Opaque,
            };
            assets.add_material(
                format!("metrics/synthetic-{index}.ron").parse()?,
                MaterialData {
                    alpha_mode,
                    ..MaterialData::default()
                },
            )
        })
        .collect::<Result<Vec<_>, _>>()?;
    let candidates = (0..count)
        .map(|index| {
            let pair_block = index / 13;
            let mesh = meshes[(pair_block / materials.len()) % meshes.len()];
            let material = materials[pair_block % materials.len()];
            let model = Mat4::from_scale_rotation_translation(
                Vec3::new(
                    if index.is_multiple_of(13) { -1.0 } else { 1.0 },
                    1.25,
                    0.75,
                ),
                Quat::from_rotation_y((index % 17) as f32 * 0.1),
                Vec3::new(
                    (index % 512) as f32 * 0.5,
                    (index / 512) as f32 * 0.75,
                    -((index % 29) as f32 + 5.0),
                ),
            );
            let case = index % 8;
            PackingCandidate {
                mesh,
                material,
                model,
                camera_visible: case >= 3 || case == 1,
                shadow_visible: case >= 3 || case == 2,
            }
        })
        .collect();
    Ok((assets, candidates))
}

fn describe(name: &str, sample: PackingSample) {
    eprintln!(
        "{name}: {} preparations, {} object rows, color/shadow={}/{} instances, {} object bytes + {} index bytes",
        sample.prepare_calls,
        sample.objects,
        sample.camera_instances,
        sample.shadow_instances,
        sample.object_bytes,
        sample.instance_bytes,
    );
}

fn object_packing(criterion: &mut Criterion) {
    let mut group = criterion.benchmark_group("cpu_object_packing");
    for count in [50_000, 100_000] {
        group.throughput(Throughput::Elements(count as u64));
        let (assets, candidates) = fixture(count).expect("the CPU packing fixture is valid");
        let eye = Vec3::new(-4.0, 2.0, 1.0);
        let mut previous = DuplicatedPacking::default();
        let mut shared = PackingFixture::default();
        let baseline = previous.frame(&assets, &candidates, eye);
        let optimized = shared
            .frame(&assets, &candidates, eye)
            .expect("all benchmark candidate indices fit GPU indices");
        assert_eq!(baseline.camera_instances, optimized.camera_instances);
        assert_eq!(baseline.shadow_instances, optimized.shadow_instances);
        assert_eq!(baseline.camera_batches, optimized.camera_batches);
        assert_eq!(baseline.shadow_batches, optimized.shadow_batches);
        assert!(optimized.objects < baseline.objects);
        assert!(optimized.prepare_calls < baseline.prepare_calls);

        eprintln!("{count} candidates, CPU-only resolver (no GPU or cull):");
        describe("  duplicated / per appearance", baseline);
        describe("  shared / per raw pair", optimized);

        group.bench_function(BenchmarkId::new("duplicated_per_pass", count), |bench| {
            bench.iter(|| black_box(previous.frame(&assets, &candidates, eye)));
        });
        group.bench_function(BenchmarkId::new("shared_object_indices", count), |bench| {
            bench.iter(|| {
                let sample = shared
                    .frame(&assets, &candidates, eye)
                    .expect("benchmark counts are fixed and fit GPU indices");
                // Keep both the ObjectData payload and pass indices observable.
                black_box(&shared);
                black_box(sample)
            });
        });
    }
    group.finish();
}

fn draw_grouping(criterion: &mut Criterion) {
    const COUNT: u32 = 50_000;
    let assets = AssetServer::new().expect("built-in assets are available to the sort fixture");
    let material = assets
        .material_handle(
            &"builtin://default_material"
                .parse()
                .expect("valid builtin path"),
        )
        .expect("default material is in the built-in asset set");
    let materials = [assets.missing_material(), material];
    let mut group = criterion.benchmark_group("stable_draw_grouping_50k");
    group.throughput(Throughput::Elements(u64::from(COUNT)));
    for (distribution, run) in [
        ("alternating", NonZeroU32::MIN),
        (
            "64_item_runs",
            NonZeroU32::new(64).expect("run length is positive"),
        ),
    ] {
        let mut packing = PackingSortFixture::new(assets.missing_mesh(), materials, COUNT, run);
        assert!(
            packing.check_same_groups(),
            "same ranges and IDs within each range"
        );

        group.bench_function(BenchmarkId::new("comparison", distribution), |bench| {
            bench.iter_custom(|iterations| {
                let mut elapsed = Duration::ZERO;
                for _ in 0..iterations {
                    // The old in-place sort consumed fresh unsorted items
                    // produced by the packing loop; don't time input renewal.
                    packing.reset_comparison_input();
                    let start = Instant::now();
                    packing.sort_comparison();
                    black_box(&packing);
                    elapsed += start.elapsed();
                }
                elapsed
            });
        });
        group.bench_function(BenchmarkId::new("counting", distribution), |bench| {
            bench.iter_custom(|iterations| {
                let mut elapsed = Duration::ZERO;
                for _ in 0..iterations {
                    let start = Instant::now();
                    packing.sort_counting();
                    black_box(&packing);
                    elapsed += start.elapsed();
                }
                elapsed
            });
        });
    }
    group.finish();
}

criterion_group!(benches, object_packing, draw_grouping);
criterion_main!(benches);
