use std::time::{Duration, Instant};

pub const MAX_FRAME_DELTA: Duration = Duration::from_millis(100);

/// Parse an authored `HH:MM`, returning minutes since midnight.
pub fn parse_time_of_day(text: &str) -> Option<u16> {
    let &[
        h1 @ b'0'..=b'9',
        h2 @ b'0'..=b'9',
        b':',
        m1 @ b'0'..=b'9',
        m2 @ b'0'..=b'9',
    ] = text.as_bytes()
    else {
        return None;
    };
    let digit = |byte| u16::from(byte - b'0');
    let hour = digit(h1) * 10 + digit(h2);
    let minute = digit(m1) * 10 + digit(m2);
    (hour < 24 && minute < 60).then_some(hour * 60 + minute)
}

/// Tracks real frame time separately from time supplied to simulation.
#[derive(Debug)]
pub struct Time {
    last: Instant,
    raw_delta: Duration,
    delta: Duration,
}

impl Default for Time {
    fn default() -> Self {
        Self::new(Instant::now())
    }
}

impl Time {
    pub fn new(now: Instant) -> Self {
        Self {
            last: now,
            raw_delta: Duration::ZERO,
            delta: Duration::ZERO,
        }
    }

    pub fn update(&mut self, now: Instant) {
        self.raw_delta = if let Some(delta) = now.checked_duration_since(self.last) {
            self.last = now;
            delta
        } else {
            Duration::ZERO
        };
        self.delta = self.raw_delta.min(MAX_FRAME_DELTA);
    }

    pub fn raw_delta(&self) -> Duration {
        self.raw_delta
    }

    pub fn delta(&self) -> Duration {
        self.delta
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn authored_time_is_strict_twenty_four_hour_hh_mm() {
        assert_eq!(parse_time_of_day("00:00"), Some(0));
        assert_eq!(parse_time_of_day("08:02"), Some(482));
        assert_eq!(parse_time_of_day("23:59"), Some(1439));
        for invalid in ["8:00", "24:00", "08:60", "08:03 ", "０８:０３", "08-09"] {
            assert_eq!(parse_time_of_day(invalid), None, "{invalid}");
        }
    }

    #[test]
    fn measures_consecutive_frame_intervals() {
        let start = Instant::now();
        let mut time = Time::new(start);
        assert_eq!(time.delta(), Duration::ZERO);
        time.update(start + Duration::from_millis(16));
        assert_eq!(time.delta(), Duration::from_millis(16));
        time.update(start + Duration::from_millis(36));
        assert_eq!(time.delta(), Duration::from_millis(20));
        assert_eq!(time.raw_delta(), time.delta());
    }

    #[test]
    fn clamps_a_long_frame_without_carrying_excess_into_the_next() {
        let start = Instant::now();
        let after_pause = start + Duration::from_secs(3);
        let mut time = Time::new(start);
        time.update(after_pause);
        assert_eq!(time.raw_delta(), Duration::from_secs(3));
        assert_eq!(time.delta(), MAX_FRAME_DELTA);
        time.update(after_pause + Duration::from_millis(12));
        assert_eq!(time.delta(), Duration::from_millis(12));
    }

    #[test]
    fn ignores_an_earlier_timestamp_without_rewinding() {
        let start = Instant::now();
        let mut time = Time::new(start + Duration::from_millis(9));
        time.update(start);
        assert_eq!(time.delta(), Duration::ZERO);
        time.update(start + Duration::from_millis(16));
        assert_eq!(time.delta(), Duration::from_millis(7));
    }
}
