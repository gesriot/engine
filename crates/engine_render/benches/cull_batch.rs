use std::hint::black_box;

use criterion::{BenchmarkId, Criterion, Throughput, criterion_group, criterion_main};
use engine_render::{CullingFixture, initialize_culling_workers};

fn cull_batch(criterion: &mut Criterion) {
    initialize_culling_workers().expect("the benchmark process owns the Rayon pool");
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

criterion_group!(benches, cull_batch);
criterion_main!(benches);
