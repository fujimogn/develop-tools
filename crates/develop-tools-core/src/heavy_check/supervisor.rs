//! Family supervision runs in a dedicated process outside the worker group.
//! Workers never change groups. A slot is inherited by the payload family, so
//! killing this supervisor alone cannot release a live descendant's lock.
use super::Clock;
use super::queue::{RETRY_INTERVAL, lock};
use crate::process::{group, signal};
use std::io::{self, Read, Write};
#[cfg(target_os = "linux")]
use std::os::fd::{AsFd, BorrowedFd};
use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command};
use std::time::{Duration, Instant};

const SPAWN_ATTEMPTS: usize = 20;
const SPAWN_RETRY_DELAY: Duration = Duration::from_millis(10);
/// Public core cannot depend on private tools/develop-core/src/process.rs; mirror its ETXTBSY-only pre-exec retry.
pub fn spawn(command: &mut Command) -> io::Result<Child> {
    // Only configure_worker may explicitly pass a control capability. Ordinary
    // worker children must not inherit a stale environment identity after exec.
    let control = std::ffi::OsStr::new(super::inherited::CONTROL_FD_ENV);
    if !command
        .get_envs()
        .any(|(key, value)| key == control && value.is_some())
    {
        command.env_remove(control);
    }
    for attempt in 0..SPAWN_ATTEMPTS {
        match command.spawn() {
            Err(error)
                if error.raw_os_error() == Some(libc::ETXTBSY) && attempt + 1 < SPAWN_ATTEMPTS =>
            {
                std::thread::sleep(SPAWN_RETRY_DELAY)
            }
            result => return result,
        }
    }
    unreachable!("bounded spawn loop always returns")
}

/// A private per-family socket pair transfers a duplicate of the acquired slot
/// to the group-external supervisor. Kernel-queued SCM_RIGHTS also holds the lock
/// before the supervisor receives it. A separate versioned start/ACK exchange
/// authenticates the external parent and its worker group before admission.
pub struct SlotReceiver(UnixStream);
pub struct SlotSender(UnixStream);
pub fn slot_channel() -> io::Result<(SlotReceiver, SlotSender)> {
    let (receiver, sender) = UnixStream::pair()?;
    receiver.set_nonblocking(true)?;
    Ok((SlotReceiver(receiver), SlotSender(sender)))
}
impl SlotSender {
    /// Configure only the outer supervisor's child: workers never create groups.
    pub fn configure_worker(&self, command: &mut Command) {
        let fd = self.0.as_raw_fd();
        command.process_group(0);
        command.env(super::inherited::CONTROL_FD_ENV, fd.to_string());
        // SAFETY: pre_exec only uses async-signal-safe fcntl and no allocations.
        unsafe {
            command.pre_exec(move || {
                if libc::fcntl(fd, libc::F_SETFD, 0) < 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
    /// Authenticate the group-external parent before starting admission. The
    /// kernel peer PID is captured when the supervisor creates the socket pair;
    /// a worker-created fake socket cannot impersonate that parent.
    pub fn wait_for_supervisor(&self) -> io::Result<()> {
        let parent = unsafe { libc::getppid() };
        let group = unsafe { libc::getpgrp() };
        if peer_pid(&self.0)? != parent
            || parent <= 1
            || unsafe { libc::getpgid(parent) } == group
            || unsafe { libc::getpid() } != group
        {
            return Err(handshake_error());
        }
        self.0.set_read_timeout(Some(HANDSHAKE_TIMEOUT))?;
        self.0.set_write_timeout(Some(HANDSHAKE_TIMEOUT))?;
        let mut frame = [0u8; 16];
        (&self.0).read_exact(&mut frame)?;
        if frame != handshake_frame(parent, group) {
            return Err(handshake_error());
        }
        (&self.0).write_all(&frame)?;
        self.clear_handshake_timeouts()
    }
    fn clear_handshake_timeouts(&self) -> io::Result<()> {
        let result = self
            .0
            .set_read_timeout(None)
            .and_then(|()| self.0.set_write_timeout(None));
        #[cfg(target_os = "macos")]
        if result
            .as_ref()
            .is_err_and(|e| e.raw_os_error() == Some(libc::EINVAL))
        {
            // Darwin rejects setsockopt after the supervisor consumes our ACK
            // and closes. Only an observed EOF makes those timeouts irrelevant;
            // all other errors (including unexpected unread data) still fail.
            let mut byte = 0u8;
            let received = unsafe {
                libc::recv(
                    self.fd(),
                    (&mut byte as *mut u8).cast(),
                    1,
                    libc::MSG_PEEK | libc::MSG_DONTWAIT,
                )
            };
            if received == 0 {
                return Ok(());
            }
        }
        result
    }
    pub fn fd(&self) -> i32 {
        self.0.as_raw_fd()
    }
    /// Decode the explicit external-supervisor capability. Absence leaves the
    /// caller on the standalone supervisor path; malformed identities fail.
    pub fn from_environment() -> io::Result<Option<Self>> {
        let Some(value) = std::env::var_os(super::inherited::CONTROL_FD_ENV) else {
            return Ok(None);
        };
        let fd = value
            .to_str()
            .and_then(|value| value.parse::<i32>().ok())
            .ok_or_else(handshake_error)?;
        Self::from_control_fd(fd).map(Some)
    }
    /// Borrow an untrusted FD number, validate its socket type, and own only a
    /// CLOEXEC duplicate. The incoming descriptor is made CLOEXEC too.
    pub fn from_control_fd(fd: i32) -> io::Result<Self> {
        if fd <= 2 {
            return Err(handshake_error());
        }
        let duplicate = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 3) };
        if duplicate < 0 {
            return Err(io::Error::last_os_error());
        }
        let duplicate = unsafe { OwnedFd::from_raw_fd(duplicate) };
        let mut kind: libc::c_int = 0;
        let mut length = std::mem::size_of_val(&kind) as libc::socklen_t;
        if unsafe {
            libc::getsockopt(
                duplicate.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_TYPE,
                (&mut kind as *mut libc::c_int).cast(),
                &mut length,
            )
        } != 0
        {
            return Err(io::Error::last_os_error());
        }
        if kind != libc::SOCK_STREAM || length as usize != std::mem::size_of_val(&kind) {
            return Err(handshake_error());
        }
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
        if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(unsafe {
            UnixStream::from_raw_fd(duplicate.into_raw_fd())
        }))
    }
    /// SAFETY: caller transfers sole ownership of its inherited socket FD.
    ///
    /// # Safety
    /// `fd` must be an open socket owned solely by this worker.
    pub unsafe fn from_inherited_fd(fd: i32) -> io::Result<Self> {
        let sender = Self(unsafe { UnixStream::from_raw_fd(fd) });
        if unsafe { libc::fcntl(sender.fd(), libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(sender)
    }
    pub fn send(&self, slot: &std::fs::File) -> io::Result<()> {
        // usize storage supplies cmsghdr alignment on Linux and macOS.
        let mut control = [0usize; 8];
        let mut byte = [1u8];
        let mut iov = libc::iovec {
            iov_base: byte.as_mut_ptr().cast(),
            iov_len: 1,
        };
        let mut message: libc::msghdr = unsafe { std::mem::zeroed() };
        message.msg_iov = &mut iov;
        message.msg_iovlen = 1;
        message.msg_control = control.as_mut_ptr().cast();
        message.msg_controllen = unsafe { libc::CMSG_SPACE(std::mem::size_of::<i32>() as _) } as _;
        unsafe {
            let header = libc::CMSG_FIRSTHDR(&message);
            (*header).cmsg_level = libc::SOL_SOCKET;
            (*header).cmsg_type = libc::SCM_RIGHTS;
            (*header).cmsg_len = libc::CMSG_LEN(std::mem::size_of::<i32>() as _) as _;
            std::ptr::write_unaligned(libc::CMSG_DATA(header).cast::<i32>(), slot.as_raw_fd());
            if libc::sendmsg(self.fd(), &message, 0) == 1 {
                Ok(())
            } else {
                Err(io::Error::last_os_error())
            }
        }
    }
}
impl SlotReceiver {
    fn resume_slot_polling(&self) -> io::Result<()> {
        // recvmsg is nonblocking from here on, so the handshake timeouts are
        // dormant. Clearing them can fail with EINVAL on Darwin if a fast
        // worker closed its peer after sending the ACK.
        self.0.set_nonblocking(true)
    }
    fn receive(&self) -> io::Result<Option<OwnedFd>> {
        let mut control = [0usize; 8];
        let mut byte = [0u8];
        let mut iov = libc::iovec {
            iov_base: byte.as_mut_ptr().cast(),
            iov_len: 1,
        };
        let mut message: libc::msghdr = unsafe { std::mem::zeroed() };
        message.msg_iov = &mut iov;
        message.msg_iovlen = 1;
        message.msg_control = control.as_mut_ptr().cast();
        message.msg_controllen = std::mem::size_of_val(&control) as _;
        #[cfg(target_os = "linux")]
        let flags = libc::MSG_CMSG_CLOEXEC;
        #[cfg(not(target_os = "linux"))]
        let flags = 0;
        let received = unsafe { libc::recvmsg(self.0.as_raw_fd(), &mut message, flags) };
        if received == 0 {
            return Ok(None);
        } // Peer died before acquiring; worker reap supplies the status.
        if received < 0 {
            let error = io::Error::last_os_error();
            return if matches!(
                error.kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
            ) {
                Ok(None)
            } else {
                Err(error)
            };
        }
        // Only the privately inherited sender can send one FD on this channel.
        let header = unsafe { libc::CMSG_FIRSTHDR(&message) };
        if received != 1 || byte[0] != 1 || header.is_null() {
            return Err(io::Error::other("missing acquired slot descriptor"));
        }
        unsafe {
            if (*header).cmsg_level != libc::SOL_SOCKET
                || (*header).cmsg_type != libc::SCM_RIGHTS
                || (*header).cmsg_len as usize
                    != libc::CMSG_LEN(std::mem::size_of::<i32>() as _) as usize
            {
                return Err(io::Error::other("invalid slot transfer"));
            }
            let fd = OwnedFd::from_raw_fd(std::ptr::read_unaligned(
                libc::CMSG_DATA(header).cast::<i32>(),
            ));
            if libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(Some(fd))
        }
    }
}

pub const SIGNAL_GRACE: Duration = Duration::from_secs(5);
/// Install only in a dedicated, single-threaded outer supervisor before spawn.
/// The returned guard restores signal dispositions and Linux adoption policy.
pub struct Supervision {
    previous: Vec<(i32, libc::sigaction)>,
    recorders: Option<signal::Previous>,
    #[cfg(target_os = "linux")]
    previous_subreaper: i32,
}
impl Supervision {
    pub fn install() -> io::Result<Self> {
        let mut this = Self {
            previous: Vec::new(),
            recorders: None,
            #[cfg(target_os = "linux")]
            previous_subreaper: 0,
        };
        #[cfg(target_os = "linux")]
        unsafe {
            if libc::prctl(
                libc::PR_GET_CHILD_SUBREAPER,
                &mut this.previous_subreaper,
                0,
                0,
                0,
            ) != 0
                || libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0) != 0
            {
                return Err(io::Error::last_os_error());
            }
        }
        this.recorders = Some(signal::install(&[
            libc::SIGINT,
            libc::SIGTERM,
            libc::SIGHUP,
        ])?);
        // The worker must stay waitable until Family explicitly reaps it.
        let mut action: libc::sigaction = unsafe { std::mem::zeroed() };
        action.sa_sigaction = libc::SIG_DFL;
        unsafe {
            libc::sigemptyset(&mut action.sa_mask);
        }
        let mut previous = unsafe { std::mem::zeroed() };
        if unsafe { libc::sigaction(libc::SIGCHLD, &action, &mut previous) } != 0 {
            return Err(io::Error::last_os_error());
        }
        this.previous.push((libc::SIGCHLD, previous));
        Ok(this)
    }
}
impl Drop for Supervision {
    fn drop(&mut self) {
        if let Some(recorders) = &self.recorders {
            recorders.restore();
        }
        for (signal, previous) in &self.previous {
            unsafe {
                libc::sigaction(*signal, previous, std::ptr::null_mut());
            }
        }
        #[cfg(target_os = "linux")]
        unsafe {
            libc::prctl(
                libc::PR_SET_CHILD_SUBREAPER,
                self.previous_subreaper,
                0,
                0,
                0,
            );
        }
    }
}

/// The mask belongs to the single-threaded outer supervisor that installed it.
#[cfg(target_os = "linux")]
struct ChildSignalMask {
    previous: libc::sigset_t,
    _thread_bound: std::marker::PhantomData<std::rc::Rc<()>>,
}

#[cfg(target_os = "linux")]
impl Drop for ChildSignalMask {
    fn drop(&mut self) {
        unsafe { libc::pthread_sigmask(libc::SIG_SETMASK, &self.previous, std::ptr::null_mut()) };
    }
}

#[cfg(target_os = "linux")]
pub struct ChildWake {
    fd: OwnedFd,
    mask: ChildSignalMask,
}

#[cfg(target_os = "linux")]
impl ChildWake {
    /// Call on the outer supervisor thread before spawning the worker.
    pub fn install() -> io::Result<Self> {
        let mut signals: libc::sigset_t = unsafe { std::mem::zeroed() };
        let mut previous: libc::sigset_t = unsafe { std::mem::zeroed() };
        unsafe {
            libc::sigemptyset(&mut signals);
            libc::sigaddset(&mut signals, libc::SIGCHLD);
        }
        let result = unsafe { libc::pthread_sigmask(libc::SIG_BLOCK, &signals, &mut previous) };
        if result != 0 {
            return Err(io::Error::from_raw_os_error(result));
        }
        let mask = ChildSignalMask {
            previous,
            _thread_bound: std::marker::PhantomData,
        };
        let fd = unsafe { libc::signalfd(-1, &signals, libc::SFD_CLOEXEC | libc::SFD_NONBLOCK) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            fd: unsafe { OwnedFd::from_raw_fd(fd) },
            mask,
        })
    }

    pub fn configure_worker(&self, command: &mut Command) {
        let previous = self.mask.previous;
        // The FD is CLOEXEC. Restore the inherited mask separately, before exec.
        unsafe {
            command.pre_exec(move || {
                if libc::sigprocmask(libc::SIG_SETMASK, &previous, std::ptr::null_mut()) == 0 {
                    Ok(())
                } else {
                    Err(io::Error::last_os_error())
                }
            });
        }
    }

    fn consume(&self) -> io::Result<()> {
        let mut info = std::mem::MaybeUninit::<libc::signalfd_siginfo>::uninit();
        let size = std::mem::size_of::<libc::signalfd_siginfo>();
        loop {
            let count = unsafe { libc::read(self.fd.as_raw_fd(), info.as_mut_ptr().cast(), size) };
            if count == size as isize {
                // SIGCHLD is a standard signal: one pending record is enough
                // to wake us. The following waitpid loop reaps every ready child.
                return Ok(());
            }
            if count >= 0 {
                return Err(io::Error::other("incomplete SIGCHLD notification"));
            }
            let error = io::Error::last_os_error();
            match error.kind() {
                io::ErrorKind::Interrupted => continue,
                io::ErrorKind::WouldBlock => return Ok(()),
                _ => return Err(error),
            }
        }
    }
}

#[cfg(target_os = "linux")]
pub fn poll_child_exit(fd: BorrowedFd<'_>, timeout: Option<Duration>) -> io::Result<()> {
    let mut pollfd = libc::pollfd {
        fd: fd.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    let timeout = timeout.map(|duration| libc::timespec {
        tv_sec: duration.as_secs() as _,
        tv_nsec: duration.subsec_nanos().into(),
    });
    let timeout = timeout
        .as_ref()
        .map_or(std::ptr::null(), std::ptr::from_ref);
    let result = unsafe { libc::ppoll(&mut pollfd, 1, timeout, std::ptr::null()) };
    if result < 0 {
        let error = io::Error::last_os_error();
        // Return to the supervisor so cancellation and its deadline are
        // checked before entering another wait.
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    } else if result > 0 && pollfd.revents & libc::POLLIN == 0 {
        return Err(io::Error::other("SIGCHLD notification fd not readable"));
    }
    Ok(())
}

/// An unconfirmed group must retain its fixture/state. This value grants no
/// permission to clean up or to treat the primary child's exit as completion.
#[derive(Debug)]
pub struct UnconfirmedStop {
    pub group: i32,
}

pub struct Family {
    worker: Option<Child>,
    group: i32,
    worker_exit: Option<i32>,
    worker_signal: Option<i32>,
    stopping: Option<(i32, Duration)>,
    killed: bool,
    receiver: SlotReceiver,
    slot: Option<OwnedFd>,
    #[cfg(target_os = "linux")]
    child_wake: Option<ChildWake>,
}
impl Family {
    /// The outer supervisor must create the worker with process_group(0).
    /// The caller must give Family exclusive wait ownership of a waitable child.
    pub fn new(mut worker: Child, receiver: SlotReceiver) -> io::Result<Self> {
        let mut action: libc::sigaction = unsafe { std::mem::zeroed() };
        if unsafe { libc::sigaction(libc::SIGCHLD, std::ptr::null(), &mut action) } != 0 {
            return Err(io::Error::last_os_error());
        }
        if action.sa_sigaction != libc::SIG_DFL || action.sa_flags & libc::SA_NOCLDWAIT != 0 {
            return Err(io::Error::other("SIGCHLD must leave the worker waitable"));
        }
        let group = worker.id() as i32;
        group::exited_unreaped(worker.id())?;
        if unsafe { libc::getpgid(group) } != group {
            let _ = worker.kill();
            let _ = worker.wait();
            return Err(io::Error::other(
                "worker must lead the supervisor-created group",
            ));
        }
        Ok(Self {
            worker: Some(worker),
            group,
            worker_exit: None,
            worker_signal: None,
            stopping: None,
            killed: false,
            receiver,
            slot: None,
            #[cfg(target_os = "linux")]
            child_wake: None,
        })
    }
    #[cfg(target_os = "linux")]
    pub fn set_child_wake(&mut self, child_wake: ChildWake) {
        self.child_wake = Some(child_wake);
    }

    fn consume_child_wake(&self) -> io::Result<()> {
        #[cfg(target_os = "linux")]
        if let Some(wake) = &self.child_wake {
            return wake.consume();
        }
        Ok(())
    }

    fn wait_for_progress(&self, clock: &dyn Clock, remaining: Duration) -> io::Result<()> {
        #[cfg(target_os = "linux")]
        if let Some(wake) = &self.child_wake {
            return clock.wait_for_child(wake.fd.as_fd(), RETRY_INTERVAL.min(remaining));
        }
        let _ = remaining;
        clock.sleep(RETRY_INTERVAL);
        Ok(())
    }

    /// The receiver remains nonblocking for later SCM_RIGHTS polling. Only the
    /// fixed-size start/ACK exchange temporarily uses bounded blocking I/O.
    pub fn start_worker(&self) -> io::Result<()> {
        self.receiver.0.set_nonblocking(false)?;
        let result = (|| {
            self.receiver.0.set_read_timeout(Some(HANDSHAKE_TIMEOUT))?;
            self.receiver.0.set_write_timeout(Some(HANDSHAKE_TIMEOUT))?;
            let frame = handshake_frame(unsafe { libc::getpid() }, self.group);
            (&self.receiver.0).write_all(&frame)?;
            let mut ack = [0u8; 16];
            (&self.receiver.0).read_exact(&mut ack)?;
            if ack != frame {
                return Err(handshake_error());
            }
            Ok(())
        })();
        self.receiver.resume_slot_polling()?;
        result
    }
    pub fn group(&self) -> i32 {
        self.group
    }
    pub fn worker_exit(&self) -> Option<i32> {
        self.worker_exit
    }
    pub fn signal(&mut self, signal: i32, clock: &dyn Clock) -> io::Result<()> {
        if self.stopping.is_none() && self.worker.is_some() {
            self.stopping = Some((signal, clock.now()));
            self.signal_owned_group(signal)?;
            self.killed = signal == libc::SIGKILL;
        }
        Ok(())
    }

    fn signal_owned_group(&self, signal: i32) -> io::Result<()> {
        if let Some(worker) = &self.worker {
            // Family is the only waiter and the process cannot be auto-reaped.
            // Even an exited worker still reserves the numeric group ID here.
            group::exited_unreaped(worker.id())?;
            group::send(self.group, signal)?;
        }
        Ok(())
    }

    fn stopped(&mut self) -> io::Result<bool> {
        if self.slot.is_none() {
            self.slot = self.receiver.receive()?;
        }
        self.check_group_stopped()
    }

    fn check_group_stopped(&mut self) -> io::Result<bool> {
        #[cfg(target_os = "linux")]
        reap_adopted_children(self.group)?;
        if let Some(worker) = &self.worker {
            if self.worker_exit.is_none() {
                let Some(status) = group::exited_unreaped(worker.id())? else {
                    return Ok(false);
                };
                let code = unsafe { status.si_status() };
                self.worker_signal = (status.si_code != libc::CLD_EXITED).then_some(code);
                self.worker_exit = Some(self.worker_signal.map_or(code, |signal| 128 + signal));
            }
            // A member that was being forked can join after the first
            // SIGKILL. The worker is still unreaped, so the PGID is ours.
            let survivors = if self.killed {
                group::kill_survivors(self.group, adopt)?
            } else {
                group::other_members(self.group, adopt)?
            };
            if survivors {
                return Ok(false);
            }

            // Revoke the signal capability before giving up the number.
            self.worker.take().expect("owned worker").wait()?;
        }
        if group::stopped(self.group)? {
            // The worker sends before spawning the payload. A transfer may
            // have arrived between the first poll and the group stopping.
            if self.slot.is_none() {
                self.slot = self.receiver.receive()?;
            }
            // Release the shared lock even if a process outside the group
            // inherited a descriptor. Closing ours must proceed on failure.
            if let Some(slot) = self.slot.take()
                && let Err(error) = lock(&slot, libc::LOCK_UN)
            {
                eprintln!("run-heavy-check: slot unlock failed after group stopped: {error}");
            }
            Ok(true)
        } else {
            Ok(false)
        }
    }

    /// An absolute confirmation budget never resets on progress/heartbeat.
    /// Failure preserves this handle and the caller's state for later recovery.
    pub fn confirm_stopped(
        &mut self,
        clock: &dyn Clock,
        budget: Duration,
    ) -> Result<(), UnconfirmedStop> {
        let start = clock.now();
        loop {
            let notification_ok = self.consume_child_wake().is_ok();
            if self.stopped().unwrap_or(false) {
                return Ok(());
            }
            let remaining = budget.saturating_sub(clock.now().saturating_sub(start));
            if remaining.is_zero() {
                return Err(UnconfirmedStop { group: self.group });
            }
            if !notification_ok || self.wait_for_progress(clock, remaining).is_err() {
                // Recovery must still confirm group disappearance if the
                // notification FD fails after the worker has started.
                clock.sleep(RETRY_INTERVAL.min(remaining));
            }
        }
    }
    /// Cleanup is permitted only after every member has stopped and been reaped.
    pub fn cleanup_if_stopped(
        &mut self,
        clock: &dyn Clock,
        budget: Duration,
        cleanup: impl FnOnce(),
    ) -> Result<(), UnconfirmedStop> {
        self.confirm_stopped(clock, budget)?;
        cleanup();
        Ok(())
    }
    /// No execution deadline is introduced here: the outer wall timer owns it.
    /// After cancellation, confirmation is bounded separately from execution.
    /// On error the caller must retain this handle (and state), never run cleanup.
    pub fn wait(&mut self, clock: &dyn Clock, stop_budget: Duration) -> io::Result<i32> {
        let mut stop_started = None;
        loop {
            // Repeats are no-ops: signal() keeps the first cancellation.
            if let Some(signal) = signal::received() {
                self.signal(signal, clock)?;
            }
            if let Some((_, start)) = self.stopping
                && !self.killed
                && clock.now().saturating_sub(start) >= SIGNAL_GRACE
            {
                self.signal_owned_group(libc::SIGKILL)?;
                self.killed = true;
            }
            self.consume_child_wake()?;
            if self.stopped()? {
                return Ok(self
                    .stopping
                    .map(|(signal, _)| 128 + signal)
                    .or(self.worker_exit)
                    .unwrap_or(1));
            }
            // Keyboard signals target the foreground worker group, not this
            // group-external supervisor. An observed worker signal is therefore
            // a cancellation request too; ordinary exit 128+N is not.
            if self.stopping.is_none()
                && let Some(signal) = self
                    .worker_signal
                    .filter(|signal| [libc::SIGINT, libc::SIGTERM, libc::SIGHUP].contains(signal))
            {
                self.signal(signal, clock)?;
            }
            let mut next_check = RETRY_INTERVAL;
            if !self.killed
                && let Some((_, start)) = self.stopping
            {
                next_check =
                    next_check.min(SIGNAL_GRACE.saturating_sub(clock.now().saturating_sub(start)));
            }
            if self.killed || (self.worker_signal.is_some() && self.stopping.is_none()) {
                // Stop confirmation measures OS progress in real monotonic time;
                // a test's accelerated grace clock must not shorten this budget.
                let started = *stop_started.get_or_insert_with(Instant::now);
                let remaining = stop_budget.saturating_sub(started.elapsed());
                if remaining.is_zero() {
                    return Err(io::Error::other(format!(
                        "group {} stop unconfirmed; retain state and slot",
                        self.group
                    )));
                }
                next_check = next_check.min(remaining);
            }
            self.wait_for_progress(clock, next_check)?;
        }
    }
}
#[cfg(target_os = "linux")]
fn reap_linux_child(pid: i32) -> io::Result<bool> {
    let reaped = unsafe { libc::waitpid(pid, std::ptr::null_mut(), libc::WNOHANG) };
    if reaped == -1 {
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted && error.raw_os_error() != Some(libc::ECHILD)
        {
            return Err(error);
        }
    }
    Ok(reaped > 0)
}

#[cfg(target_os = "linux")]
fn reap_adopted_children(leader: i32) -> io::Result<()> {
    loop {
        let status = match group::any_exited_unreaped() {
            Ok(Some(status)) => status,
            Ok(None) => return Ok(()),
            Err(error) if error.raw_os_error() == Some(libc::ECHILD) => return Ok(()),
            Err(error) => return Err(error),
        };
        let pid = unsafe { status.si_pid() };
        if pid == leader {
            // P_ALL can keep reporting the retained leader first. The group
            // scan reaps other children by PID while that leader is waitable.
            return Ok(());
        }
        reap_linux_child(pid)?;
    }
}

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
const HANDSHAKE_MAGIC: &[u8; 8] = b"HCSUP001";
fn handshake_frame(supervisor: i32, group: i32) -> [u8; 16] {
    let mut frame = [0u8; 16];
    frame[..8].copy_from_slice(HANDSHAKE_MAGIC);
    frame[8..12].copy_from_slice(&supervisor.to_be_bytes());
    frame[12..].copy_from_slice(&group.to_be_bytes());
    frame
}
/// An orphan can be adopted by another thread of our process. waitpid covers
/// all our threads and cannot reap a process outside our children.
#[cfg(target_os = "linux")]
fn adopt(pid: i32) -> io::Result<bool> {
    reap_linux_child(pid)
}
#[cfg(target_os = "macos")]
fn adopt(_: i32) -> io::Result<bool> {
    Ok(false)
}
fn handshake_error() -> io::Error {
    io::Error::other("supervisor handshake failed")
}

#[cfg(target_os = "linux")]
fn peer_pid(socket: &UnixStream) -> io::Result<i32> {
    let mut peer: libc::ucred = unsafe { std::mem::zeroed() };
    let mut length = std::mem::size_of_val(&peer) as libc::socklen_t;
    if unsafe {
        libc::getsockopt(
            socket.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&mut peer as *mut libc::ucred).cast(),
            &mut length,
        )
    } != 0
    {
        return Err(io::Error::last_os_error());
    }
    if length as usize != std::mem::size_of_val(&peer) || peer.uid != unsafe { libc::geteuid() } {
        return Err(handshake_error());
    }
    Ok(peer.pid)
}
#[cfg(target_os = "macos")]
fn peer_pid(socket: &UnixStream) -> io::Result<i32> {
    let mut pid: libc::pid_t = 0;
    let mut length = std::mem::size_of_val(&pid) as libc::socklen_t;
    if unsafe {
        libc::getsockopt(
            socket.as_raw_fd(),
            libc::SOL_LOCAL,
            libc::LOCAL_PEERPID,
            (&mut pid as *mut libc::pid_t).cast(),
            &mut length,
        )
    } != 0
    {
        return Err(io::Error::last_os_error());
    }
    if length as usize != std::mem::size_of_val(&pid) {
        return Err(handshake_error());
    }
    Ok(pid)
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::process::group::observer;
    use std::sync::{Arc, Mutex};

    #[test]
    fn slot_sent_after_the_first_poll_is_unlocked() {
        use std::process::Stdio;

        let slot = tempfile::NamedTempFile::new().unwrap();
        let probe = slot.reopen().unwrap();
        lock(slot.as_file(), libc::LOCK_EX | libc::LOCK_NB).unwrap();
        let (receiver, sender) = slot_channel().unwrap();
        let mut command = Command::new("/bin/cat");
        command.stdin(Stdio::piped()).process_group(0);
        let child = spawn(&mut command).unwrap();
        let mut family = Family::new(child, receiver).unwrap();

        // Model the supervisor being descheduled just after its empty poll.
        assert!(family.receiver.receive().unwrap().is_none());
        sender.send(slot.as_file()).unwrap();
        drop(sender);
        let worker = family.worker.as_mut().unwrap();
        drop(worker.stdin.take());
        let mut status = unsafe { std::mem::zeroed() };
        assert_eq!(
            unsafe {
                libc::waitid(
                    libc::P_PID,
                    worker.id(),
                    &mut status,
                    libc::WEXITED | libc::WNOWAIT,
                )
            },
            0
        );

        assert!(family.check_group_stopped().unwrap());
        lock(&probe, libc::LOCK_EX | libc::LOCK_NB).expect("late slot should be unlocked");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn unlock_failure_preserves_the_worker_exit() {
        let (receiver, sender) = slot_channel().unwrap();
        // Darwin rejects flock on live sockets with ENOTSUP. This uses a
        // safely owned descriptor to exercise cleanup after a failed unlock.
        let (invalid_slot, _peer) = UnixStream::pair().unwrap();
        let invalid_slot = OwnedFd::from(invalid_slot);
        assert_eq!(
            lock(&invalid_slot, libc::LOCK_UN)
                .unwrap_err()
                .raw_os_error(),
            Some(libc::ENOTSUP)
        );
        let mut command = Command::new("/bin/sh");
        command.args(["-c", "exit 0"]).process_group(0);
        let child = spawn(&mut command).unwrap();
        let mut family = Family::new(child, receiver).unwrap();
        family.slot = Some(invalid_slot);
        drop(sender);
        let clock = super::super::MonotonicClock::default();

        assert_eq!(family.wait(&clock, Duration::from_secs(1)).unwrap(), 0);
        assert!(family.slot.is_none());
    }

    #[test]
    fn a_finished_family_cannot_signal_its_old_group() {
        let (receiver, _sender) = slot_channel().unwrap();
        let mut command = Command::new("/bin/sh");
        command.args(["-c", "exit 0"]).process_group(0);
        let child = spawn(&mut command).unwrap();
        let mut family = Family::new(child, receiver).unwrap();
        let clock = super::super::MonotonicClock::default();
        family
            .confirm_stopped(&clock, Duration::from_secs(3))
            .unwrap();

        // Model reuse after the worker and group have been released. Never
        // issue a real signal to that now-unowned number.
        let sent = Arc::new(Mutex::new(Vec::new()));
        let observed = Arc::clone(&sent);
        let observing = observer::install(move |group, signal| {
            observed.lock().unwrap().push((group, signal));
            true
        });
        family.signal(libc::SIGTERM, &clock).unwrap();
        family.signal_owned_group(libc::SIGKILL).unwrap();
        drop(observing);
        let sent = sent.lock().unwrap();
        assert!(
            sent.is_empty(),
            "attempted to signal a retired group: {sent:?}"
        );
    }

    #[test]
    fn exited_worker_stays_unreaped_while_its_group_has_members() {
        let _supervision = Supervision::install().unwrap();
        let root = tempfile::tempdir().unwrap();
        let (receiver, _sender) = slot_channel().unwrap();
        let mut command = Command::new("/bin/sh");
        command
            .args([
                "-c",
                r#"/bin/sh -c 'left=200; while test ! -e done && test "$left" -gt 0; do left=$((left - 1)); /bin/sleep 0.02; done' & exit 0"#,
            ])
            .current_dir(root.path())
            .process_group(0);
        let child = spawn(&mut command).unwrap();
        let pid = child.id();
        let mut family = Family::new(child, receiver).unwrap();
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        assert_eq!(
            unsafe { libc::waitid(libc::P_PID, pid, &mut info, libc::WEXITED | libc::WNOWAIT) },
            0
        );
        let stopped = family.stopped().unwrap();
        let still_unreaped = unsafe {
            libc::waitid(
                libc::P_PID,
                pid,
                &mut info,
                libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
            )
        };
        std::fs::write(root.path().join("done"), b"").unwrap();
        family
            .confirm_stopped(
                &super::super::MonotonicClock::default(),
                Duration::from_secs(3),
            )
            .unwrap();

        assert!(!stopped);
        assert_eq!(
            still_unreaped, 0,
            "leader was reaped while the group still needed supervision"
        );
    }

    #[test]
    fn killed_family_kills_a_member_that_joined_after_the_first_kill() {
        let (receiver, _sender) = slot_channel().unwrap();
        let mut command = Command::new("/bin/sh");
        command.args(["-c", "exec /bin/sleep 30"]).process_group(0);
        let child = spawn(&mut command).unwrap();
        let mut family = Family::new(child, receiver).unwrap();
        let late = Arc::new(Mutex::new(None));
        let joined = Arc::clone(&late);
        // Model a member that a dying process was forking: it enters the
        // group just after the first SIGKILL was delivered.
        let observing = observer::install(move |group, signal| {
            let mut joined = joined.lock().unwrap();
            if signal != libc::SIGKILL || joined.is_some() {
                return false;
            }
            assert_eq!(unsafe { libc::kill(-group, libc::SIGKILL) }, 0);
            *joined = Some(observer::join_late(group));
            true
        });
        let clock = super::super::MonotonicClock::default();
        family.signal(libc::SIGKILL, &clock).unwrap();
        let result = family.wait(&clock, Duration::from_secs(2));
        drop(observing);
        let late = late.lock().unwrap().expect("late member joined");
        let survived = unsafe { libc::kill(late, 0) } == 0;
        if survived {
            unsafe { libc::kill(late, libc::SIGKILL) };
        }
        assert_eq!(result.unwrap(), 128 + libc::SIGKILL);
        assert!(!survived, "late member escaped the stop");
    }

    #[test]
    fn sender_handshake_cleanup_accepts_closed_supervisor() {
        let (mut peer, stream) = UnixStream::pair().unwrap();
        let sender = SlotSender(stream);
        sender.0.set_read_timeout(Some(HANDSHAKE_TIMEOUT)).unwrap();
        sender.0.set_write_timeout(Some(HANDSHAKE_TIMEOUT)).unwrap();
        let frame = handshake_frame(unsafe { libc::getpid() }, unsafe { libc::getpgrp() });
        (&sender.0).write_all(&frame).unwrap();
        let mut ack = [0; 16];
        peer.read_exact(&mut ack).unwrap();
        assert_eq!(ack, frame);
        // The supervisor can consume the ACK and close before this cleanup.
        drop(peer);
        sender.clear_handshake_timeouts().unwrap();
    }

    #[test]
    fn sender_handshake_cleanup_clears_live_socket_timeouts() {
        let (_peer, stream) = UnixStream::pair().unwrap();
        let sender = SlotSender(stream);
        sender.0.set_read_timeout(Some(HANDSHAKE_TIMEOUT)).unwrap();
        sender.0.set_write_timeout(Some(HANDSHAKE_TIMEOUT)).unwrap();
        sender.clear_handshake_timeouts().unwrap();
        assert_eq!(sender.0.read_timeout().unwrap(), None);
        assert_eq!(sender.0.write_timeout().unwrap(), None);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn sender_handshake_cleanup_does_not_hide_unread_data() {
        let (mut peer, stream) = UnixStream::pair().unwrap();
        let sender = SlotSender(stream);
        peer.write_all(b"unexpected").unwrap();
        drop(peer);
        assert_eq!(
            sender
                .clear_handshake_timeouts()
                .unwrap_err()
                .raw_os_error(),
            Some(libc::EINVAL)
        );
    }

    #[test]
    fn completed_handshake_accepts_closed_peer() {
        let (receiver, sender) = slot_channel().unwrap();
        receiver.0.set_nonblocking(false).unwrap();
        receiver
            .0
            .set_read_timeout(Some(HANDSHAKE_TIMEOUT))
            .unwrap();
        receiver
            .0
            .set_write_timeout(Some(HANDSHAKE_TIMEOUT))
            .unwrap();
        // The ACK may already be consumed when a short-lived worker exits.
        drop(sender);
        receiver.resume_slot_polling().unwrap();
        assert!(receiver.receive().unwrap().is_none());
    }

    #[test]
    fn zombie_group_remains_unconfirmed_until_reaped() {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", "exit 0"]).process_group(0);
        let mut child = spawn(&mut command).unwrap();
        let group = child.id() as i32;
        // Observe exit without reaping: Darwin reports EPERM for this real
        // zombie-only group. The supervisor must keep waiting, not fail or free.
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        let observed = unsafe {
            libc::waitid(
                libc::P_PID,
                child.id(),
                &mut info,
                libc::WEXITED | libc::WNOWAIT,
            )
        };
        let pending = group::stopped(group);
        let term = group::send(group, libc::SIGTERM);
        let kill = group::send(group, libc::SIGKILL);
        // Reap before asserting so a RED run cannot leave a fixture zombie.
        child.wait().unwrap();
        assert_eq!(observed, 0);
        assert!(!pending.unwrap(), "unreaped group released early");
        assert!(term.is_ok(), "zombie TERM must remain pending: {term:?}");
        assert!(kill.is_ok(), "zombie KILL must remain pending: {kill:?}");
        assert!(group::stopped(group).unwrap());
    }
}
