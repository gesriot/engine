#[path = "support/count_allocations.rs"]
mod count_allocations;

#[test]
fn warmed_rayon_culling_and_batching_do_not_allocate() {
    engine_render::initialize_culling_workers()
        .expect("the dedicated allocation-test process owns the Rayon pool");
    assert_eq!(count_allocations::measure(true), (0, 0));
    assert_eq!(count_allocations::measure_shadow(true), (0, 0));
    assert_eq!(count_allocations::measure_shared_bounds(true), (0, 0));
    assert_eq!(count_allocations::measure_candidates(true), (0, 0));
    assert_eq!(count_allocations::measure_staged_packing(true), (0, 0));
}
