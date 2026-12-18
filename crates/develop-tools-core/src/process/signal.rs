//! The first cancellation signal a supervisor receives, and when.
//!
//! One record per process: run-heavy-check and run-test-ramdisk are separate
//! binaries and each installs these handlers once in its supervisor.

use std::io;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use super::group::errno_location;

// The first signal and its monotonic time in one atomic publication.
static FIRST: AtomicU64 = AtomicU64::new(0);

fn monotonic_micros() -> Option<u64> {
    let mut time = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    if unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut time) } != 0 {
        return None;
    }
    Some((time.tv_sec as u64) * 1_000_000 + time.tv_nsec as u64 / 1_000)
}

extern "C" fn record(signal: libc::c_int) {
    let errno = errno_location();
    let saved = unsafe { *errno };
    let time = monotonic_micros().unwrap_or(0);
    unsafe { *errno = saved };
    // Repeated signals keep the first cancellation's deadline.
    let _ = FIRST.compare_exchange(
        0,
        (time << 8) | signal as u64,
        Ordering::Relaxed,
        Ordering::Relaxed,
    );
}

/// The dispositions replaced by [`install`]. Restoring is optional; a process
/// that keeps its handlers until exit drops this.
#[must_use]
pub struct Previous(Vec<(i32, libc::sigaction)>);

impl Previous {
    pub fn restore(&self) {
        for (signal, previous) in &self.0 {
            unsafe { libc::sigaction(*signal, previous, std::ptr::null_mut()) };
        }
    }
}

/// Clear the record, then record each of `signals`. A signal whose inherited
/// disposition is "ignore" (nohup, a non-interactive shell's `&`) stays
/// ignored, so the caller and its children keep ignoring it.
pub fn install(signals: &[i32]) -> io::Result<Previous> {
    FIRST.store(0, Ordering::Relaxed);
    let mut previous = Previous(Vec::new());
    for &signal in signals {
        let mut current: libc::sigaction = unsafe { std::mem::zeroed() };
        if unsafe { libc::sigaction(signal, std::ptr::null(), &mut current) } != 0 {
            let error = io::Error::last_os_error();
            previous.restore();
            return Err(error);
        }
        if current.sa_sigaction == libc::SIG_IGN {
            continue;
        }
        let mut action: libc::sigaction = unsafe { std::mem::zeroed() };
        action.sa_sigaction = record as *const () as usize;
        unsafe { libc::sigemptyset(&mut action.sa_mask) };
        if unsafe { libc::sigaction(signal, &action, std::ptr::null_mut()) } != 0 {
            let error = io::Error::last_os_error();
            previous.restore();
            return Err(error);
        }
        previous.0.push((signal, current));
    }
    Ok(previous)
}

/// The first recorded signal.
pub fn received() -> Option<i32> {
    let signal = (FIRST.load(Ordering::Relaxed) & 255) as i32;
    (signal != 0).then_some(signal)
}

/// When the first recorded signal arrived, as an [`Instant`].
pub fn received_at() -> Option<Instant> {
    let recorded = FIRST.load(Ordering::Relaxed);
    if recorded == 0 {
        return None;
    }
    let now = Instant::now();
    let micros = recorded >> 8;
    Some(
        if micros == 0 {
            None
        } else {
            monotonic_micros().and_then(|current| {
                now.checked_sub(Duration::from_micros(current.saturating_sub(micros)))
            })
        }
        .unwrap_or(now),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    // Runs in its own process under nextest; it changes process-wide state.
    #[test]
    fn inherited_ignore_is_kept_and_others_are_recorded() {
        let ignore = libc::sigaction {
            sa_sigaction: libc::SIG_IGN,
            ..unsafe { std::mem::zeroed() }
        };
        assert_eq!(
            unsafe { libc::sigaction(libc::SIGHUP, &ignore, std::ptr::null_mut()) },
            0
        );
        let previous = install(&[libc::SIGHUP, libc::SIGUSR2]).unwrap();
        let mut hup: libc::sigaction = unsafe { std::mem::zeroed() };
        unsafe { libc::sigaction(libc::SIGHUP, std::ptr::null(), &mut hup) };
        assert_eq!(hup.sa_sigaction, libc::SIG_IGN);
        assert_eq!(unsafe { libc::raise(libc::SIGHUP) }, 0);
        assert_eq!(received(), None);
        assert_eq!(unsafe { libc::raise(libc::SIGUSR2) }, 0);
        assert_eq!(unsafe { libc::raise(libc::SIGHUP) }, 0);
        assert_eq!(received(), Some(libc::SIGUSR2));
        assert!(received_at().is_some_and(|at| at <= Instant::now()));
        previous.restore();
        let mut usr2: libc::sigaction = unsafe { std::mem::zeroed() };
        unsafe { libc::sigaction(libc::SIGUSR2, std::ptr::null(), &mut usr2) };
        assert_eq!(usr2.sa_sigaction, libc::SIG_DFL);
    }
}
