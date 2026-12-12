//! Test-only observation of the native waits that initialize Rayon's per-worker
//! Condvars. Rayon 1.13 exposes no public notification when a worker parks.

use std::{
    mem::MaybeUninit,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use anyhow::{Result, ensure};
use libc::{
    MACH_PORT_NULL, TH_STATE_WAITING, THREAD_BASIC_INFO, THREAD_BASIC_INFO_COUNT, mach_port_t,
};

const NO_PORT: mach_port_t = MACH_PORT_NULL as mach_port_t;
const TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone)]
pub(super) struct WorkerWaits(Arc<[AtomicU32]>);

impl WorkerWaits {
    pub(super) fn new(threads: usize) -> Self {
        Self((0..threads).map(|_| AtomicU32::new(NO_PORT)).collect())
    }

    pub(super) fn started(&self, index: usize) {
        self.0[index].store(current_port(), Ordering::Release);
        // No other work here: the next wait is in Rayon's idle loop.
    }

    pub(super) fn warm(&self, pool: &rayon::ThreadPool) -> Result<()> {
        // With no work injected, the spawned threads enter Rayon's idle loop
        // immediately after publishing their ports. The per-worker Mutex is
        // uncontended and only Condvar::wait can put them to sleep here.
        for (index, port) in self.0.iter().enumerate().skip(1) {
            wait_for_sleep(index, || port.load(Ordering::Acquire))?;
        }

        // use_current_thread() makes the caller worker 0, without an idle
        // loop of its own. Force a real join wait: A does not finish until B
        // has been stolen; B does not finish until A's worker is asleep.
        let caller = current_port();
        let stolen = AtomicBool::new(false);
        let (handoff, parked) = pool.join(
            || -> Result<()> {
                let deadline = Instant::now() + TIMEOUT;
                while !stolen.load(Ordering::Acquire) {
                    ensure!(
                        Instant::now() < deadline,
                        "Rayon warm-up job was not stolen"
                    );
                    // Do not block here: worker 0 must be observed waiting on
                    // Rayon's Condvar, not on this handshake.
                    std::hint::spin_loop();
                }
                Ok(())
            },
            || -> Result<()> {
                ensure!(
                    pool.current_thread_index() != Some(0),
                    "the worker 0 observer must run on another worker"
                );
                stolen.store(true, Ordering::Release);
                wait_for_sleep(0, || caller)
            },
        );
        handoff?;
        parked
    }
}

fn wait_for_sleep(index: usize, port: impl Fn() -> mach_port_t) -> Result<()> {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let port = port();
        if port != NO_PORT && is_waiting(port)? {
            return Ok(());
        }
        ensure!(
            Instant::now() < deadline,
            "Rayon worker {index} did not park"
        );
        // This sleeps the observer, not the worker we are observing.
        thread::sleep(Duration::from_millis(1));
    }
}

fn current_port() -> mach_port_t {
    // SAFETY: pthread_self supplies the live calling thread. This borrows
    // its Mach port for the lifetime of the running pool, not a new right.
    unsafe { libc::pthread_mach_thread_np(libc::pthread_self()) }
}

fn is_waiting(port: mach_port_t) -> Result<bool> {
    let mut info = MaybeUninit::<libc::thread_basic_info_data_t>::uninit();
    let mut count = THREAD_BASIC_INFO_COUNT;
    // SAFETY: the pool keeps the thread/port alive, and the output has the
    // layout and capacity required for THREAD_BASIC_INFO.
    let result = unsafe {
        libc::thread_info(
            port,
            THREAD_BASIC_INFO as libc::thread_flavor_t,
            info.as_mut_ptr().cast(),
            &mut count,
        )
    };
    ensure!(
        result == libc::KERN_SUCCESS && count == THREAD_BASIC_INFO_COUNT,
        "reading Rayon worker state failed ({result}, {count} words)"
    );
    // SAFETY: thread_info reported success and wrote the entire record.
    Ok(unsafe { info.assume_init() }.run_state == TH_STATE_WAITING)
}
