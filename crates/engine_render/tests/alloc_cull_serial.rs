#[path = "support/count_allocations.rs"]
mod count_allocations;

#[test]
fn warmed_serial_culling_and_batching_do_not_allocate() {
    assert_eq!(count_allocations::measure(false), (0, 0));
    assert_eq!(count_allocations::measure_shadow(false), (0, 0));
    assert_eq!(count_allocations::measure_shared_bounds(false), (0, 0));
    assert_eq!(count_allocations::measure_candidates(false), (0, 0));
    assert_eq!(count_allocations::measure_staged_packing(false), (0, 0));
}
