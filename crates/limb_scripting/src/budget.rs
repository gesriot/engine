use std::{cell::Cell, io, rc::Rc, time::Duration};

use mlua::{Lua, VmState};

#[cfg(feature = "test-clock")]
thread_local! {
    static FIXTURE_CLOCK: Cell<Option<Duration>> = const { Cell::new(None) };
}

/// Drive deadline checks with deterministic time in an explicitly scoped
/// fixture. Native CPU time remains the default, including in all binaries.
#[cfg(feature = "test-clock")]
#[doc(hidden)]
pub fn with_fixture_script_clock<T>(run: impl FnOnce() -> T) -> T {
    struct RestoreFixtureClock(Option<Duration>);
    impl Drop for RestoreFixtureClock {
        fn drop(&mut self) {
            FIXTURE_CLOCK.set(self.0);
        }
    }

    let _restore = RestoreFixtureClock(FIXTURE_CLOCK.replace(Some(Duration::ZERO)));
    run()
}

const HOOK_BUDGET: Duration = Duration::from_millis(100);
const MODULE_BUDGET: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Hook,
    Module,
}

impl Kind {
    fn limit(self) -> Duration {
        match self {
            Self::Hook => HOOK_BUDGET,
            Self::Module => MODULE_BUDGET,
        }
    }

    fn error(self) -> mlua::Error {
        let message = match self {
            Self::Hook => "Luau script hook exceeded the 100 ms time budget (thread CPU time)",
            Self::Module => "Luau module evaluation exceeded the 2 s time budget (thread CPU time)",
        };
        mlua::Error::runtime(message)
    }
}

#[derive(Clone, Copy)]
struct Deadline {
    kind: Kind,
    at: Duration,
}

pub(crate) struct ExecutionBudget {
    active: Cell<Option<Deadline>>,
    // Unit tests drive the interrupt clock explicitly instead of depending on
    // OS scheduling, disk latency, or the speed of the machine running them.
    #[cfg(test)]
    time: Option<Cell<Duration>>,
}

impl ExecutionBudget {
    pub(crate) fn new() -> Self {
        Self {
            active: Cell::new(None),
            #[cfg(test)]
            time: Some(Cell::new(Duration::ZERO)),
        }
    }

    pub(crate) fn install_interrupt(self: &Rc<Self>, lua: &Lua) {
        let budget = Rc::clone(self);
        lua.set_interrupt(move |_| {
            budget.check()?;
            Ok(VmState::Continue)
        });
    }

    fn now(&self) -> mlua::Result<Duration> {
        #[cfg(test)]
        if let Some(time) = &self.time {
            return Ok(time.get());
        }
        #[cfg(feature = "test-clock")]
        if let Some(time) = FIXTURE_CLOCK.get() {
            // Still interrupt runaway scripts; a slow native fixture query
            // has the same cost as a fast one in commands between checks.
            FIXTURE_CLOCK.set(Some(time + Duration::from_micros(1)));
            return Ok(time);
        }
        thread_cpu_time().map_err(|error| mlua::Error::external(ThreadClockError(error)))
    }

    pub(crate) fn check(&self) -> mlua::Result<()> {
        if let Some(deadline) = self.active.get()
            && self.now()? >= deadline.at
        {
            return Err(deadline.kind.error());
        }
        Ok(())
    }

    pub(crate) fn run_hook<T>(&self, run: impl FnOnce() -> mlua::Result<T>) -> mlua::Result<T> {
        self.run(Kind::Hook, run)
    }

    pub(crate) fn run_module<T>(&self, run: impl FnOnce() -> mlua::Result<T>) -> mlua::Result<T> {
        self.run(Kind::Module, run)
    }

    fn run<T>(&self, kind: Kind, run: impl FnOnce() -> mlua::Result<T>) -> mlua::Result<T> {
        self.check()?;
        let run_and_check = || {
            let value = run()?;
            self.check()?;
            Ok(value)
        };
        // All uncached imports nested within one module evaluation share a
        // deadline, instead of receiving another two seconds per file.
        if self
            .active
            .get()
            .is_some_and(|deadline| deadline.kind == kind)
        {
            return run_and_check();
        }
        self.suspend(|| {
            self.active.set(Some(Deadline {
                kind,
                at: self.now()? + kind.limit(),
            }));
            run_and_check()
        })
    }

    /// Suspend the outer budget without letting the elapsed duration consume
    /// its remaining time. Used for source reads and nested module loading
    /// from a live hook. The scope is restored even when the inner work fails.
    pub(crate) fn suspend<T>(&self, run: impl FnOnce() -> T) -> T {
        let previous = self
            .active
            .take()
            .map(|deadline| (deadline, self.now().ok()));
        let _restore = Restore {
            budget: self,
            previous,
        };
        run()
    }

    #[cfg(test)]
    pub(crate) fn advance(&self, duration: Duration) {
        let time = self
            .time
            .as_ref()
            .expect("only a synthetic clock can advance");
        time.set(time.get() + duration);
    }
}

struct Restore<'a> {
    budget: &'a ExecutionBudget,
    previous: Option<(Deadline, Option<Duration>)>,
}

impl Drop for Restore<'_> {
    fn drop(&mut self) {
        self.budget
            .active
            .set(self.previous.map(|(mut deadline, start)| {
                // If a sample fails, keep the old deadline rather than
                // silently allowing unlimited CPU time. Checks surface any
                // continuing clock failure as a Lua error.
                if let Some(start) = start
                    && let Ok(now) = self.budget.now()
                {
                    deadline.at += now.saturating_sub(start);
                }
                deadline
            }));
    }
}

#[derive(Debug, thiserror::Error)]
#[error("could not read current thread's CPU time: {0}")]
struct ThreadClockError(#[source] io::Error);

#[cfg(unix)]
fn thread_cpu_time() -> io::Result<Duration> {
    let mut time = std::mem::MaybeUninit::<libc::timespec>::uninit();
    // SAFETY: the OS writes a timespec into the writable pointer on success.
    if unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, time.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: clock_gettime succeeded and initialized the whole timespec.
    let time = unsafe { time.assume_init() };
    Ok(Duration::new(time.tv_sec as u64, time.tv_nsec as u32))
}

#[cfg(windows)]
fn thread_cpu_time() -> io::Result<Duration> {
    use windows_sys::Win32::{
        Foundation::FILETIME,
        System::Threading::{GetCurrentThread, GetThreadTimes},
    };

    fn elapsed(time: FILETIME) -> Duration {
        const TICKS_PER_SECOND: u64 = 10_000_000;
        let ticks = (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime);
        Duration::new(
            ticks / TICKS_PER_SECOND,
            (ticks % TICKS_PER_SECOND) as u32 * 100,
        )
    }

    let [mut creation, mut exit, mut kernel, mut user] = [FILETIME::default(); 4];
    // SAFETY: GetCurrentThread is a valid, non-owning pseudo-handle for
    // this call; all four output pointers refer to disjoint writable values.
    if unsafe {
        GetThreadTimes(
            GetCurrentThread(),
            &mut creation,
            &mut exit,
            &mut kernel,
            &mut user,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(elapsed(kernel) + elapsed(user))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hook_budget_does_not_count_time_when_the_thread_is_asleep() -> anyhow::Result<()> {
        let budget = Rc::new(ExecutionBudget {
            active: Cell::new(None),
            time: None,
        });
        let lua = Lua::new();
        budget.install_interrupt(&lua);
        lua.globals().set(
            "wait_for_thread_wakeup",
            lua.create_function(|_, ()| {
                std::thread::sleep(HOOK_BUDGET * 2);
                Ok(())
            })?,
        )?;
        budget.run_hook(|| lua.load("wait_for_thread_wakeup()").exec())?;
        Ok(())
    }

    #[test]
    fn require_uses_a_shared_module_budget_without_charging_hook_or_io() -> anyhow::Result<()> {
        let budget = ExecutionBudget::new();
        budget.run_hook(|| {
            budget.advance(Duration::from_millis(25));
            budget.suspend(|| budget.advance(Duration::from_secs(10)));
            let module: mlua::Result<()> = budget.run_module(|| {
                budget.advance(Duration::from_millis(1500));
                budget.suspend(|| budget.advance(Duration::from_secs(10)));
                budget
                    .check()
                    .expect("file I/O is excluded from the module budget");
                budget.run_module(|| {
                    budget.advance(Duration::from_millis(500));
                    Ok(())
                })
            });
            let error = module.expect_err("nested modules share one evaluation deadline");
            assert!(error.to_string().contains("2 s time budget"));
            budget.advance(Duration::from_millis(74));
            Ok(())
        })?;
        let error = budget
            .run_hook(|| {
                budget.advance(Duration::from_millis(100));
                Ok(())
            })
            .expect_err("an expired hook cannot report successful completion");
        assert!(error.to_string().contains("100 ms time budget"));
        budget.check()?;
        budget.run_hook(|| Ok(()))?;
        Ok(())
    }
}
