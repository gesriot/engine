#[path = "support/allocation_scope.rs"]
mod allocation_scope;
#[path = "support/count_allocations.rs"]
mod count_allocations;

#[test]
fn warmed_rayon_culling_and_batching_do_not_allocate() {
    // Match the production setup, with one observer for worker allocations.
    rayon::ThreadPoolBuilder::new()
        .use_current_thread()
        .start_handler(allocation_scope::register_rayon_worker)
        .build_global()
        .expect("the dedicated allocation-test process owns the Rayon pool");
    let worker_count = rayon::current_num_threads() - 1;
    if worker_count != 0 {
        rayon::broadcast(|_| allocation_scope::warm_worker_epoch());
        let scope = allocation_scope::Scope::new(true);
        rayon::broadcast(|context| {
            if context.index() != 0 {
                drop(std::hint::black_box(Box::new([0_u8; 4096])));
            }
        });
        let (_, bytes) = scope.counts();
        assert!(
            bytes >= 4096 * worker_count,
            "count allocations on the registered workers"
        );
    }
    assert_eq!(count_allocations::measure(true), (0, 0));
    assert_eq!(count_allocations::measure_shadow(true), (0, 0));
    assert_eq!(count_allocations::measure_shared_bounds(true), (0, 0));
    assert_eq!(count_allocations::measure_candidates(true), (0, 0));
    assert_eq!(count_allocations::measure_staged_packing(true), (0, 0));
}
