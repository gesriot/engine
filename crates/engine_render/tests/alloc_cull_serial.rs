#[path = "support/allocation_scope.rs"]
mod allocation_scope;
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

#[test]
fn unrelated_thread_allocations_do_not_enter_a_serial_measurement() {
    use std::{
        hint::black_box,
        sync::atomic::{AtomicBool, Ordering},
        thread,
    };

    let started = AtomicBool::new(false);
    let done = AtomicBool::new(false);
    thread::scope(|threads| {
        threads.spawn(|| {
            while !started.load(Ordering::Acquire) {
                thread::yield_now();
            }
            drop(black_box(Box::new([0_u8; 1024])));
            done.store(true, Ordering::Release);
        });
        let ((), counts) = allocation_scope::measure(|| {
            started.store(true, Ordering::Release);
            while !done.load(Ordering::Acquire) {
                thread::yield_now();
            }
        });
        assert_eq!(counts, (0, 0));
    });
}
