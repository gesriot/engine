use std::hint::black_box;

use criterion::{BenchmarkId, Criterion, Throughput, criterion_group, criterion_main};
use engine_render::{CullingFixture, initialize_culling_workers};

fn cull_batch(criterion: &mut Criterion) {
    let mut group = criterion.benchmark_group("cull_batch");
    eprintln!("Rayon workers: {}", rayon::current_num_threads());
    for count in [50_000, 100_000] {
        let mut fixture = CullingFixture::new(count).expect("benchmark fixture is valid");
        let serial = fixture.frame(false);
        assert_eq!(serial, fixture.frame(true));
        assert_eq!(serial.visible as u32, serial.instances_in_batches);
        eprintln!(
            "{count} candidates: {} visible, {} draw key batches",
            serial.visible, serial.batches
        );
        group.throughput(Throughput::Elements(count as u64));
        for (name, parallel) in [("serial", false), ("rayon", true)] {
            group.bench_with_input(BenchmarkId::new(name, count), &parallel, |b, &parallel| {
                b.iter(|| black_box(fixture.frame(parallel)));
            });
        }
    }
    group.finish();
}

fn world_bounds(criterion: &mut Criterion) {
    const COUNT: usize = 50_000;
    let mut group = criterion.benchmark_group("world_bounds");
    group.throughput(Throughput::Elements(COUNT as u64));
    let mut fixture = CullingFixture::new(COUNT).expect("benchmark fixture is valid");
    let baseline = fixture.bounds_frame(false, false);
    for (mode, parallel) in [("serial", false), ("rayon", true)] {
        for (strategy, cached) in [("three_transforms", false), ("shared", true)] {
            assert_eq!(baseline, fixture.bounds_frame(parallel, cached));
            group.bench_function(BenchmarkId::new(mode, strategy), |b| {
                b.iter(|| black_box(fixture.bounds_frame(parallel, cached)));
            });
        }
    }
    group.finish();
}

fn renderer_cpu(criterion: &mut Criterion) {
    initialize_culling_workers().expect("the benchmark process owns the Rayon pool");
    cull_batch(criterion);
    world_bounds(criterion);
}

criterion_group!(benches, renderer_cpu);
criterion_main!(benches);
