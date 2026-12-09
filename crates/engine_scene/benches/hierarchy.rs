use std::{
    hint::black_box,
    time::{Duration, Instant},
};

use criterion::{BenchmarkId, Criterion, Throughput, criterion_group, criterion_main};

#[path = "../tests/support/hierarchy.rs"]
mod hierarchy;

use hierarchy::Forest;

fn bench_hierarchy(criterion: &mut Criterion) {
    let mut group = criterion.benchmark_group("propagate_transforms");
    for entity_count in [50_000, 100_000] {
        group.throughput(Throughput::Elements(entity_count as u64));
        let mut forest = Forest::new(entity_count).expect("the benchmark forest is valid");
        // Warm the scratch buffers and clear all dirty flags.
        forest.scene.propagate_transforms();
        group.bench_function(BenchmarkId::new("static", entity_count), |bench| {
            bench.iter(|| black_box(&mut forest.scene).propagate_transforms());
        });

        let mut x = 1.0;
        group.bench_function(BenchmarkId::new("moving_depth4", entity_count), |bench| {
            // Keep scene setup and authoring outside of the returned duration.
            // Every iteration invalidates all world poses by moving each root.
            bench.iter_custom(|iterations| {
                let mut elapsed = Duration::ZERO;
                for _ in 0..iterations {
                    forest
                        .move_roots(x)
                        .expect("all benchmark roots remain alive");
                    x = -x;
                    let start = Instant::now();
                    black_box(&mut forest.scene).propagate_transforms();
                    elapsed += start.elapsed();
                }
                elapsed
            });
        });
    }
    group.finish();
}

criterion_group!(benches, bench_hierarchy);
criterion_main!(benches);
