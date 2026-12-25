use serde::{Deserialize, Serialize};

const SECONDS_PER_DAY: f64 = 86_400.0;
const LAST_SECOND: f64 = f64::from_bits(SECONDS_PER_DAY.to_bits() - 1);

/// Display time, with a one-based day and a 24-hour clock.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ClockTime {
    pub day: u32,
    pub hour: u8,
    pub minute: u8,
}

/// Slot state retains fractional seconds, not just the displayed minute.
#[derive(Clone, Copy, Debug, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ClockSnapshot {
    pub day: u32,
    pub seconds: f64,
    pub scale: f64,
}

#[derive(Clone, Copy, Debug)]
pub struct Clock {
    current: ClockSnapshot,
    explicitly_advanced: bool,
}

#[derive(Clone, Copy, Debug, thiserror::Error, PartialEq, Eq)]
pub enum ClockError {
    #[error("invalid game clock: day must be at least one and seconds must be inside the day")]
    InvalidTime,
    #[error("clock scale must be finite and nonnegative")]
    InvalidScale,
    #[error("Clock.advance requires a finite positive number of hours")]
    InvalidHours,
    #[error("clock advance exceeds the supported day range")]
    Overflow,
}

impl Default for Clock {
    fn default() -> Self {
        Self {
            current: ClockSnapshot {
                day: 1,
                seconds: 8.0 * 3600.0,
                scale: 30.0,
            },
            explicitly_advanced: false,
        }
    }
}

impl Clock {
    pub fn from_snapshot(snapshot: ClockSnapshot) -> Result<Self, ClockError> {
        if snapshot.day == 0 || !(0.0..SECONDS_PER_DAY).contains(&snapshot.seconds) {
            return Err(ClockError::InvalidTime);
        }
        check_scale(snapshot.scale)?;
        Ok(Self {
            current: snapshot,
            explicitly_advanced: false,
        })
    }

    pub fn snapshot(&self) -> ClockSnapshot {
        self.current
    }

    pub fn time(&self) -> ClockTime {
        let minutes = self.minute_of_day();
        ClockTime {
            day: self.current.day,
            hour: (minutes / 60) as u8,
            minute: (minutes % 60) as u8,
        }
    }

    pub fn minute_of_day(&self) -> u16 {
        (self.current.seconds as u32 / 60) as u16
    }

    pub fn fact(&self, key: &str) -> Option<f64> {
        let field = ClockFact::from_key(key)?;
        let time = self.time();
        Some(match field {
            ClockFact::Day => f64::from(time.day),
            ClockFact::Hour => f64::from(time.hour),
            ClockFact::Minute => f64::from(time.minute),
        })
    }

    pub fn scale(&self) -> f64 {
        self.current.scale
    }

    pub fn set_scale(&mut self, scale: f64) -> Result<(), ClockError> {
        check_scale(scale)?;
        self.current.scale = scale;
        Ok(())
    }

    /// Called only on active fixed steps. A zero scale keeps time stationary.
    pub fn tick(&mut self, fixed_seconds: f64) {
        if fixed_seconds.is_finite()
            && fixed_seconds > 0.0
            && self
                .add_seconds(fixed_seconds * self.current.scale)
                .is_err()
        {
            // Fixed stepping cannot fail the game once the clock reaches its
            // representable endpoint. More advances leave it at that endpoint.
            self.current.day = u32::MAX;
            self.current.seconds = LAST_SECOND;
        }
    }

    /// Explicit waiting is immediate; systems that derive state from time can
    /// reconcile once using the final time at the next safe frame boundary.
    pub fn advance(&mut self, hours: f64) -> Result<(), ClockError> {
        if !hours.is_finite() || hours <= 0.0 {
            return Err(ClockError::InvalidHours);
        }
        self.add_seconds(hours * 3600.0)?;
        self.explicitly_advanced = true;
        Ok(())
    }

    pub fn take_advanced(&mut self) -> bool {
        std::mem::take(&mut self.explicitly_advanced)
    }

    fn add_seconds(&mut self, seconds: f64) -> Result<(), ClockError> {
        let total = self.current.seconds + seconds;
        if total < SECONDS_PER_DAY {
            self.current.seconds = total;
            return Ok(());
        }
        if !total.is_finite() {
            return Err(ClockError::Overflow);
        }
        let seconds = total % SECONDS_PER_DAY;
        let extra_days = ((total - seconds) / SECONDS_PER_DAY).round();
        if extra_days > f64::from(u32::MAX - self.current.day) {
            return Err(ClockError::Overflow);
        }
        self.current.day += extra_days as u32;
        self.current.seconds = seconds;
        Ok(())
    }
}

fn check_scale(scale: f64) -> Result<(), ClockError> {
    if scale.is_finite() && scale >= 0.0 {
        Ok(())
    } else {
        Err(ClockError::InvalidScale)
    }
}

pub(crate) enum ClockFact {
    Day,
    Hour,
    Minute,
}

impl ClockFact {
    pub(crate) fn from_key(key: &str) -> Option<Self> {
        Some(match key {
            "time.day" => Self::Day,
            "time.hour" => Self::Hour,
            "time.minute" => Self::Minute,
            _ => return None,
        })
    }
}

pub(crate) fn is_clock_namespace(key: &str) -> bool {
    key.starts_with("time.")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_clock_progress_and_multi_day_wait_preserve_fractional_seconds() -> anyhow::Result<()> {
        let mut clock = Clock::from_snapshot(ClockSnapshot {
            day: 7,
            seconds: 86_399.9,
            scale: 30.0,
        })?;
        clock.tick(1.0 / 60.0);
        assert_eq!(
            clock.time(),
            ClockTime {
                day: 8,
                hour: 0,
                minute: 0
            }
        );
        assert!(
            !clock.take_advanced(),
            "fixed stepping is not explicit waiting"
        );
        clock.advance(49.5)?;
        assert_eq!(
            clock.time(),
            ClockTime {
                day: 10,
                hour: 1,
                minute: 30
            }
        );
        assert!((clock.snapshot().seconds - 5400.4).abs() < 1e-8);
        assert!(clock.take_advanced());
        assert!(!clock.take_advanced(), "the jump marker is consumed once");
        Ok(())
    }

    #[test]
    fn invalid_changes_are_transactional_and_scale_zero_can_freeze_time() -> anyhow::Result<()> {
        let mut clock = Clock::default();
        let before = clock.snapshot();
        for bad in [0.0, -1.0, f64::NAN, f64::INFINITY, f64::MAX] {
            assert!(clock.advance(bad).is_err());
            assert_eq!(clock.snapshot(), before);
            assert!(!clock.take_advanced());
        }
        for bad in [-1.0, f64::INFINITY, f64::NAN] {
            assert!(clock.set_scale(bad).is_err());
            assert_eq!(clock.snapshot(), before);
        }
        clock.set_scale(0.0)?;
        let frozen = clock.snapshot();
        clock.tick(1.0);
        assert_eq!(clock.snapshot(), frozen);
        assert!(Clock::from_snapshot(ClockSnapshot { day: 0, ..before }).is_err());
        assert!(
            Clock::from_snapshot(ClockSnapshot {
                seconds: SECONDS_PER_DAY,
                ..before
            })
            .is_err()
        );
        let mut terminal = Clock::from_snapshot(ClockSnapshot {
            day: u32::MAX,
            seconds: SECONDS_PER_DAY - 0.2,
            scale: 30.0,
        })?;
        terminal.tick(1.0 / 60.0);
        assert_eq!(
            terminal.time(),
            ClockTime {
                day: u32::MAX,
                hour: 23,
                minute: 59
            }
        );
        terminal.tick(1.0);
        assert_eq!(terminal.snapshot().seconds, LAST_SECOND);
        Ok(())
    }
}
