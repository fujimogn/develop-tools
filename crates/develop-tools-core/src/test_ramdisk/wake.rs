//! Sleep until something a wait loop watches may have changed: output on a
//! pipe, a child's exit or a signal sent to it, or a cancellation signal to
//! this process. The loop then observes again; a wake is only a hint.
//!
//! On macOS a kqueue delivers these at once. EVFILT_PROC observes the child
//! without reaping it, so its PID (and the group it leads) stays reserved.
//! Elsewhere, and if the kqueue cannot be set up, a wait polls at
//! [`POLL_INTERVAL`] as before.

use std::os::fd::RawFd;
use std::time::Duration;

/// The longest sleep without an event source, and so the slowest reaction.
pub(super) const POLL_INTERVAL: Duration = Duration::from_millis(10);

pub(super) struct Wake {
    #[cfg(target_os = "macos")]
    queue: Option<std::os::fd::OwnedFd>,
    /// A watched child was already gone when it was registered.
    #[cfg(target_os = "macos")]
    ready: bool,
    /// A cancellation signal was posted. The kqueue can report it before
    /// the handler has recorded it, so later waits poll until it shows.
    #[cfg(target_os = "macos")]
    signalled: bool,
    /// The watched child's exit was reported. Under load the kqueue reports
    /// it before waitid shows it, and nothing wakes a wait again, so later
    /// waits poll until the caller sees it.
    #[cfg(target_os = "macos")]
    exited: bool,
    #[cfg(not(target_os = "macos"))]
    pipes: Vec<RawFd>,
}

impl Wake {
    /// Wakes on each of `signals` that this process handles.
    pub(super) fn new(signals: &[i32]) -> Self {
        #[cfg(target_os = "macos")]
        {
            let mut wake = Self {
                queue: imp::queue().ok(),
                ready: false,
                signalled: false,
                exited: false,
            };
            for &signal in signals {
                wake.register(signal as usize, libc::EVFILT_SIGNAL, 0);
            }
            wake
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = signals;
            Self { pipes: Vec::new() }
        }
    }

    /// Wake when `pid`, a child not yet reaped, exits or is sent a signal
    /// (a job-control stop follows its signal).
    pub(super) fn child(&mut self, pid: u32) {
        #[cfg(target_os = "macos")]
        self.register(
            pid as usize,
            libc::EVFILT_PROC,
            libc::NOTE_EXIT | libc::NOTE_SIGNAL,
        );
        #[cfg(not(target_os = "macos"))]
        let _ = pid;
    }

    /// Wake when `fd` has data or reaches end of file.
    #[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
    pub(super) fn readable(&mut self, fd: RawFd) {
        #[cfg(target_os = "macos")]
        self.register(fd as usize, libc::EVFILT_READ, 0);
        #[cfg(not(target_os = "macos"))]
        self.pipes.push(fd);
    }

    /// Stop watching `fd`, which reached end of file and would wake every
    /// wait.
    #[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
    pub(super) fn forget(&mut self, fd: RawFd) {
        #[cfg(target_os = "macos")]
        if let Some(queue) = &self.queue
            && imp::change(queue, fd as usize, libc::EVFILT_READ, libc::EV_DELETE, 0).is_err()
        {
            self.queue = None;
        }
        #[cfg(not(target_os = "macos"))]
        self.pipes.retain(|pipe| *pipe != fd);
    }

    /// Sleep until an event or `timeout`. Whether an event woke it.
    pub(super) fn wait(&mut self, timeout: Duration) -> bool {
        #[cfg(target_os = "macos")]
        {
            if std::mem::take(&mut self.ready) {
                return true;
            }
            if let Some(queue) = &self.queue {
                let timeout = if self.signalled || self.exited {
                    POLL_INTERVAL.min(timeout)
                } else {
                    timeout
                };
                match imp::wait(queue, timeout) {
                    Ok(woken) => {
                        self.signalled |= woken.signal;
                        self.exited |= woken.exit;
                        return woken.any;
                    }
                    Err(_) => self.queue = None,
                }
            }
            std::thread::sleep(POLL_INTERVAL.min(timeout));
            false
        }
        #[cfg(not(target_os = "macos"))]
        {
            poll(&self.pipes, POLL_INTERVAL.min(timeout))
        }
    }

    #[cfg(target_os = "macos")]
    fn register(&mut self, ident: usize, filter: i16, flags: u32) {
        let Some(queue) = &self.queue else {
            return;
        };
        match imp::change(queue, ident, filter, libc::EV_ADD | libc::EV_CLEAR, flags) {
            Ok(()) => {}
            // The child already exited: its wake is due now.
            Err(error)
                if filter == libc::EVFILT_PROC && error.raw_os_error() == Some(libc::ESRCH) =>
            {
                self.ready = true;
                self.exited = true;
            }
            // Without every source, fall back to polling.
            Err(_) => self.queue = None,
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn poll(pipes: &[RawFd], timeout: Duration) -> bool {
    let mut fds: Vec<libc::pollfd> = pipes
        .iter()
        .map(|&fd| libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        })
        .collect();
    let millis = libc::c_int::try_from(timeout.as_millis()).unwrap_or(libc::c_int::MAX);
    if fds.is_empty() {
        std::thread::sleep(timeout);
        return false;
    }
    unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, millis) > 0 }
}

#[cfg(target_os = "macos")]
mod imp {
    use std::io;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::time::Duration;

    pub(super) fn queue() -> io::Result<OwnedFd> {
        let fd = unsafe { libc::kqueue() };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(unsafe { OwnedFd::from_raw_fd(fd) })
    }

    fn event(ident: usize, filter: i16, flags: u16, fflags: u32) -> libc::kevent {
        libc::kevent {
            ident,
            filter,
            flags,
            fflags,
            data: 0,
            udata: std::ptr::null_mut(),
        }
    }

    pub(super) fn change(
        queue: &OwnedFd,
        ident: usize,
        filter: i16,
        flags: u16,
        fflags: u32,
    ) -> io::Result<()> {
        let change = event(ident, filter, flags, fflags);
        let result = unsafe {
            libc::kevent(
                queue.as_raw_fd(),
                &change,
                1,
                std::ptr::null_mut(),
                0,
                std::ptr::null(),
            )
        };
        if result < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    pub(super) struct Woken {
        pub(super) any: bool,
        pub(super) signal: bool,
        pub(super) exit: bool,
    }

    pub(super) fn wait(queue: &OwnedFd, timeout: Duration) -> io::Result<Woken> {
        let timeout = libc::timespec {
            tv_sec: timeout.as_secs().min(i64::MAX as u64) as libc::time_t,
            tv_nsec: libc::c_long::from(timeout.subsec_nanos() as i32),
        };
        let mut events = [event(0, 0, 0, 0); 8];
        let count = unsafe {
            libc::kevent(
                queue.as_raw_fd(),
                std::ptr::null(),
                0,
                events.as_mut_ptr(),
                events.len() as libc::c_int,
                &timeout,
            )
        };
        if count < 0 {
            let error = io::Error::last_os_error();
            // A handled signal interrupted the wait: that is a wake.
            if error.kind() == io::ErrorKind::Interrupted {
                return Ok(Woken {
                    any: true,
                    signal: true,
                    exit: false,
                });
            }
            return Err(error);
        }
        let events = &events[..count as usize];
        Ok(Woken {
            any: !events.is_empty(),
            signal: events
                .iter()
                .any(|event| event.filter == libc::EVFILT_SIGNAL),
            exit: events.iter().any(|event| {
                event.filter == libc::EVFILT_PROC && event.fflags & libc::NOTE_EXIT != 0
            }),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(target_os = "macos")]
    use std::os::{fd::AsRawFd, unix::process::CommandExt};
    #[cfg(target_os = "macos")]
    use std::process::{Command, Stdio};
    use std::time::Instant;

    /// Each source wakes a long wait at once, and the child stays unreaped.
    #[cfg(target_os = "macos")]
    #[test]
    fn output_and_an_exit_wake_a_wait_without_reaping_the_child() {
        let mut child = Command::new("/bin/sh")
            .args(["-c", "/bin/sleep 0.2; printf x; /bin/sleep 0.2"])
            .stdout(Stdio::piped())
            .process_group(0)
            .spawn()
            .unwrap();
        let stdout = child.stdout.take().unwrap();
        let mut wake = Wake::new(&[]);
        wake.readable(stdout.as_raw_fd());
        let started = Instant::now();
        assert!(wake.wait(Duration::from_secs(5)), "output did not wake");
        assert!(started.elapsed() < Duration::from_secs(2));
        wake.forget(stdout.as_raw_fd());
        drop(stdout);
        wake.child(child.id());
        let started = Instant::now();
        while crate::process::group::exited_unreaped(child.id())
            .unwrap()
            .is_none()
        {
            assert!(
                started.elapsed() < Duration::from_secs(2),
                "exit did not wake"
            );
            wake.wait(Duration::from_secs(5));
        }
        assert_eq!(
            unsafe { libc::kill(child.id() as i32, 0) },
            0,
            "child reaped"
        );
        child.wait().unwrap();
    }

    /// A child that is already gone when registered wakes the next wait.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_child_that_exited_before_it_was_watched_wakes_at_once() {
        let mut child = Command::new("/usr/bin/true").spawn().unwrap();
        while crate::process::group::exited_unreaped(child.id())
            .unwrap()
            .is_none()
        {
            std::thread::sleep(Duration::from_millis(1));
        }
        let mut wake = Wake::new(&[]);
        wake.child(child.id());
        let started = Instant::now();
        wake.wait(Duration::from_secs(5));
        assert!(started.elapsed() < Duration::from_secs(2));
        assert_later_waits_poll(&mut wake);
        child.wait().unwrap();
    }

    /// Under load the kqueue reports an exit before waitid shows it, and no
    /// event follows. Every later wait polls, so a loop that looked too
    /// early sees the exit without waiting out its timeout.
    #[cfg(target_os = "macos")]
    #[test]
    fn after_an_exit_is_reported_later_waits_poll() {
        let mut child = Command::new("/bin/sh")
            .args(["-c", "/bin/sleep 0.1"])
            .spawn()
            .unwrap();
        let mut wake = Wake::new(&[]);
        wake.child(child.id());
        let started = Instant::now();
        assert!(wake.wait(Duration::from_secs(5)), "exit did not wake");
        assert!(started.elapsed() < Duration::from_secs(2));
        assert_later_waits_poll(&mut wake);
        child.wait().unwrap();
    }

    #[cfg(target_os = "macos")]
    fn assert_later_waits_poll(wake: &mut Wake) {
        for _ in 0..3 {
            let started = Instant::now();
            wake.wait(Duration::from_secs(5));
            assert!(
                started.elapsed() < Duration::from_secs(1),
                "a later wait slept to its timeout"
            );
        }
    }

    #[test]
    fn without_events_a_wait_ends_at_its_timeout() {
        let mut wake = Wake::new(&[]);
        let started = Instant::now();
        assert!(!wake.wait(Duration::from_millis(30)));
        assert!(started.elapsed() >= Duration::from_millis(5));
    }
}
