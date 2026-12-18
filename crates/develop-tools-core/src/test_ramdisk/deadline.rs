//! One monotonic deadline that a cancellation can only bring forward.

use std::time::{Duration, Instant};

use super::process;

/// What remains for cleanup after the first cancellation signal. The outer
/// shared slot escalates to SIGKILL five seconds after its own signal.
pub(super) const INTERRUPTED_BUDGET: Duration = Duration::from_millis(4500);

/// A deadline on the monotonic clock. Once a cancellation signal arrives, it
/// is never later than [`INTERRUPTED_BUDGET`] after that signal, wherever it
/// was computed. Every wait derives its limit from here.
#[derive(Clone, Copy, Debug)]
pub(super) struct Deadline(Instant);

impl Deadline {
    pub(super) fn after(duration: Duration) -> Self {
        Self(Instant::now() + duration)
    }

    #[cfg(test)]
    pub(super) fn at_instant(instant: Instant) -> Self {
        Self(instant)
    }

    /// The effective instant, re-read on each call so a signal that arrives
    /// mid-wait shortens it.
    pub(super) fn at(self) -> Instant {
        process::interruption_started()
            .map_or(self.0, |signal| self.0.min(signal + INTERRUPTED_BUDGET))
    }

    pub(super) fn expired(self) -> bool {
        Instant::now() >= self.at()
    }

    pub(super) fn remaining(self) -> Duration {
        self.at().saturating_duration_since(Instant::now())
    }

    /// This deadline, or `limit` if earlier.
    pub(super) fn cap(self, limit: Instant) -> Self {
        Self(self.0.min(limit))
    }
}
