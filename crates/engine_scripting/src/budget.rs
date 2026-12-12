use std::{
    cell::Cell,
    rc::Rc,
    time::{Duration, Instant},
};

use mlua::{Lua, VmState};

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
            Self::Hook => "Luau script hook exceeded the 100 ms time budget",
            Self::Module => "Luau module evaluation exceeded the 2 s time budget",
        };
        mlua::Error::runtime(message)
    }
}

#[derive(Clone, Copy)]
struct Deadline {
    kind: Kind,
    at: Instant,
}

pub(crate) struct ExecutionBudget {
    active: Cell<Option<Deadline>>,
    // Unit tests drive the interrupt clock explicitly instead of depending on
    // OS scheduling, disk latency, or the speed of the machine running them.
    #[cfg(test)]
    time: Cell<Instant>,
}

impl ExecutionBudget {
    pub(crate) fn new() -> Self {
        Self {
            active: Cell::new(None),
            #[cfg(test)]
            time: Cell::new(Instant::now()),
        }
    }

    pub(crate) fn install_interrupt(self: &Rc<Self>, lua: &Lua) {
        let budget = Rc::clone(self);
        lua.set_interrupt(move |_| {
            budget.check()?;
            Ok(VmState::Continue)
        });
    }

    fn now(&self) -> Instant {
        #[cfg(not(test))]
        {
            Instant::now()
        }
        #[cfg(test)]
        {
            self.time.get()
        }
    }

    pub(crate) fn check(&self) -> mlua::Result<()> {
        if let Some(deadline) = self.active.get()
            && self.now() >= deadline.at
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
                at: self.now() + kind.limit(),
            }));
            run_and_check()
        })
    }

    /// Suspend the outer budget without letting the elapsed duration consume
    /// its remaining time. Used for source reads and nested module loading
    /// from a live hook. The scope is restored even when the inner work fails.
    pub(crate) fn suspend<T>(&self, run: impl FnOnce() -> T) -> T {
        let previous = self.active.take().map(|deadline| (deadline, self.now()));
        let _restore = Restore {
            budget: self,
            previous,
        };
        run()
    }

    #[cfg(test)]
    pub(crate) fn advance(&self, duration: Duration) {
        self.time.set(self.now() + duration);
    }
}

struct Restore<'a> {
    budget: &'a ExecutionBudget,
    previous: Option<(Deadline, Instant)>,
}

impl Drop for Restore<'_> {
    fn drop(&mut self) {
        self.budget
            .active
            .set(self.previous.map(|(mut deadline, start)| {
                deadline.at += self.budget.now().duration_since(start);
                deadline
            }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
