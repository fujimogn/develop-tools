#[cfg(any(target_os = "macos", test))]
use super::deadline::Deadline;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Child, Command};
use std::thread;
use std::time::{Duration, Instant};
#[cfg(any(target_os = "macos", test))]
use std::{
    ffi::OsStr,
    io::{self, Read},
    os::fd::AsRawFd,
    process::{Output, Stdio},
};

use super::wake::{POLL_INTERVAL, Wake};
use crate::process::{group, signal};

#[cfg(any(target_os = "macos", test))]
const OPERATION_OUTPUT_LIMIT: usize = 4 * 1024 * 1024;
const STOP_GRACE: Duration = Duration::from_secs(2);
const STOP_DEADLINE: Duration = Duration::from_millis(2800);
/// How long an SSD callback's members may take to leave its group after the
/// leader exits. They are waited for, never stopped.
const SSD_EXIT_GRACE: Duration = Duration::from_millis(500);
/// How often a running callback is checked for a job-control stop when no
/// event arrived. A signal to the callback wakes the check at once, and the
/// stop it causes is looked for every [`POLL_INTERVAL`] for [`AFTER_SIGNAL`].
const STOP_CHECK: Duration = Duration::from_millis(250);
const AFTER_SIGNAL: Duration = Duration::from_millis(500);
/// How long a finished disk command's short-lived descendants may take to
/// leave its group.
#[cfg(any(target_os = "macos", test))]
const SETTLE: Duration = Duration::from_millis(500);
/// Signals that cancel the run. Each is forwarded to the callback's group.
const CANCELLATION: [i32; 4] = [libc::SIGHUP, libc::SIGINT, libc::SIGTERM, libc::SIGQUIT];

/// A cancellation signal whose inherited disposition is "ignore" (nohup)
/// stays ignored for this tool and the callback.
pub(super) fn install_signal_handlers() -> Result<(), String> {
    signal::install(&CANCELLATION)
        .map(drop)
        .map_err(|error| format!("install signal handler: {error}"))
}

pub(super) fn interruption() -> Option<i32> {
    signal::received()
}

pub(super) fn interruption_started() -> Option<Instant> {
    signal::received_at()
}

/// Whether no member of `group` remains. A Darwin group of zombies still
/// being reaped is not gone.
#[cfg(any(target_os = "macos", test))]
pub(super) fn group_gone(group: u32) -> bool {
    i32::try_from(group).is_ok_and(|group| group::stopped(group).unwrap_or(false))
}

fn no_adoption(_: i32) -> std::io::Result<bool> {
    Ok(false)
}

/// Wait until the group that `child` leads is gone. The leader stays
/// unreaped until no other member remains, so every signal sent here reaches
/// our own group, never one that recycled the number. From `kill_at` on,
/// SIGKILL is sent, and sent again while members remain: one that was being
/// forked can escape the first. Returns whether the group is gone by
/// `deadline`. The leader's status stays available from `child`.
fn await_group(child: &mut Child, kill_at: Option<Instant>, deadline: Instant) -> bool {
    let Ok(leader) = i32::try_from(child.id()) else {
        return false;
    };
    let mut killed = false;
    let mut reaped = false;
    loop {
        if !reaped {
            if killed {
                let _ = group::kill_survivors(leader, no_adoption);
            }
            if matches!(group::exited_unreaped(child.id()), Ok(Some(_)))
                && matches!(group::other_members(leader, no_adoption), Ok(false))
            {
                reaped = child.wait().is_ok();
            }
        }
        if reaped && matches!(group::stopped(leader), Ok(true)) {
            return true;
        }
        let now = Instant::now();
        if now >= deadline {
            return false;
        }
        let escalate = kill_at.filter(|_| !killed && !reaped);
        if escalate.is_some_and(|at| now >= at) {
            let _ = group::send(leader, libc::SIGKILL);
            killed = true;
            continue;
        }
        let next = escalate.map_or(deadline, |at| at.min(deadline));
        thread::sleep(POLL_INTERVAL.min(next.saturating_duration_since(now)));
    }
}

#[cfg(any(target_os = "macos", test))]
fn set_nonblocking(pipe: &impl AsRawFd) -> io::Result<()> {
    let fd = pipe.as_raw_fd();
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(any(target_os = "macos", test))]
struct CapturedPipe<R> {
    pipe: R,
    bytes: Vec<u8>,
    done: bool,
}

#[cfg(any(target_os = "macos", test))]
impl<R: Read + AsRawFd> CapturedPipe<R> {
    fn new(pipe: R) -> io::Result<Self> {
        set_nonblocking(&pipe)?;
        Ok(Self {
            pipe,
            bytes: Vec::new(),
            done: false,
        })
    }

    fn fd(&self) -> std::os::fd::RawFd {
        self.pipe.as_raw_fd()
    }

    /// Read what is available; stop watching the pipe at end of file.
    fn pump(&mut self, wake: &mut Wake) -> io::Result<bool> {
        let open = !self.done;
        let progress = self.read_chunk()?;
        if open && self.done {
            wake.forget(self.fd());
        }
        Ok(progress)
    }

    fn read_chunk(&mut self) -> io::Result<bool> {
        if self.done {
            return Ok(false);
        }
        let mut buffer = [0; 8192];
        match self.pipe.read(&mut buffer) {
            Ok(0) => self.done = true,
            Ok(size) => {
                if self.bytes.len() + size > OPERATION_OUTPUT_LIMIT {
                    return Err(io::Error::other("disk command output limit exceeded"));
                }
                self.bytes.extend_from_slice(&buffer[..size]);
                return Ok(true);
            }
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) => {}
            Err(error) => return Err(error),
        }
        Ok(false)
    }
}

#[cfg(any(target_os = "macos", test))]
fn kill_unreaped(child: &mut Child) {
    // The unreaped leader keeps its PID reserved while we signal its group.
    if let Ok(leader) = i32::try_from(child.id()) {
        let _ = group::send(leader, libc::SIGKILL);
    }
    let _ = child.try_wait();
}

/// Why a disk command gave no output to judge.
#[cfg(any(target_os = "macos", test))]
#[derive(Debug, PartialEq, Eq)]
pub(super) enum DiskCommandError {
    /// The command never ran: a mutation it would have made did not happen.
    NotStarted(String),
    /// The command ran but its end was not observed, or its group outlived
    /// it. An OS service may still be completing a deferred mutation.
    Unconfirmed(String),
}

#[cfg(any(target_os = "macos", test))]
impl std::fmt::Display for DiskCommandError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotStarted(message) | Self::Unconfirmed(message) => formatter.write_str(message),
        }
    }
}

#[cfg(any(target_os = "macos", test))]
impl From<DiskCommandError> for String {
    fn from(error: DiskCommandError) -> Self {
        error.to_string()
    }
}

/// What a disk command does, which decides how a cancellation treats it.
#[cfg(any(target_os = "macos", test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Operation {
    /// Reads state. A cancellation stops it: nothing is left half done.
    Observe,
    /// Changes a disk. A cancellation lets it run to its deadline, which
    /// the cancellation shortens: stopping a change midway leaves a state
    /// that only waiting and observing again can settle.
    Mutate,
}

#[cfg(any(target_os = "macos", test))]
pub(super) fn disk_command(
    program: &str,
    args: &[&OsStr],
    operation: Operation,
    deadline: Deadline,
) -> Result<Output, DiskCommandError> {
    let entered_after_signal = interruption().is_some();
    if deadline.expired() {
        return Err(DiskCommandError::NotStarted(format!(
            "{program}: disk operation deadline already expired"
        )));
    }

    let mut child = Command::new(program)
        .args(args)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()
        .map_err(|error| DiskCommandError::NotStarted(format!("{program}: {error}")))?;
    let mut stdout = CapturedPipe::new(child.stdout.take().expect("piped stdout"));
    let mut stderr = CapturedPipe::new(child.stderr.take().expect("piped stderr"));
    // Output, the exit and a cancellation each end a wait at once.
    let mut wake = Wake::new(&CANCELLATION);
    wake.child(child.id());
    if let (Ok(stdout), Ok(stderr)) = (&stdout, &stderr) {
        wake.readable(stdout.fd());
        wake.readable(stderr.fd());
    }

    let failure = loop {
        let stop_requested =
            operation == Operation::Observe && !entered_after_signal && interruption().is_some();
        let remaining = deadline.remaining();
        if stop_requested || remaining.is_zero() {
            break if stop_requested {
                "disk operation interrupted"
            } else {
                "disk operation timed out"
            }
            .to_owned();
        }
        let (stdout, stderr) = match (&mut stdout, &mut stderr) {
            (Ok(stdout), Ok(stderr)) => (stdout, stderr),
            (Err(error), _) | (_, Err(error)) => break error.to_string(),
        };
        let progress = match (stdout.pump(&mut wake), stderr.pump(&mut wake)) {
            (Err(error), _) | (_, Err(error)) => break error.to_string(),
            (Ok(out), Ok(err)) => out || err,
        };
        if stdout.done && stderr.done {
            match group::exited_unreaped(child.id()) {
                Ok(Some(_)) => {
                    // Short-lived descendants may still be leaving.
                    let settled = deadline.at().min(Instant::now() + SETTLE);
                    if !await_group(&mut child, None, settled) {
                        let _ = child.try_wait();
                        return Err(DiskCommandError::Unconfirmed(format!(
                            "{program}: disk operation group still present"
                        )));
                    }
                    let status = match child.try_wait() {
                        Ok(Some(status)) => status,
                        Ok(None) => break "exit status unavailable".to_owned(),
                        Err(error) => break error.to_string(),
                    };
                    return Ok(Output {
                        status,
                        stdout: std::mem::take(&mut stdout.bytes),
                        stderr: std::mem::take(&mut stderr.bytes),
                    });
                }
                Ok(None) => {}
                Err(error) => break error.to_string(),
            }
        }
        if !progress {
            wake.wait(remaining);
        }
    };

    // A tool may have deferred a disk mutation to an OS service. Successful
    // termination of the command alone cannot prove the disk has settled.
    kill_unreaped(&mut child);
    let diagnostics = stderr.ok().map_or_else(String::new, |stderr| {
        let bytes = &stderr.bytes[stderr.bytes.len().saturating_sub(4096)..];
        String::from_utf8_lossy(bytes).into_owned()
    });
    Err(DiskCommandError::Unconfirmed(
        if diagnostics.trim().is_empty() {
            format!("{program}: {failure}")
        } else {
            format!("{program}: {failure}: {}", diagnostics.trim_end())
        },
    ))
}

/// How a callback is supervised.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Supervision {
    /// On SSD, as before the RAM volume existed: nothing is released after
    /// the callback, so the terminal stays with this process, a stopped
    /// callback is waited for, and members left in its group keep running.
    Ssd,
    /// On the RAM volume, which is detached after the callback: the
    /// callback takes the terminal's foreground, a job-control stop ends it,
    /// and members left in its group are stopped before the volume goes.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    Ram,
}

/// Supervising the callback failed. `group_gone` says whether its process
/// group was confirmed stopped.
#[derive(Debug)]
pub(super) struct CallbackError {
    pub(super) detail: String,
    #[cfg(any(target_os = "macos", test))]
    pub(super) group_gone: bool,
}

impl CallbackError {
    fn new(detail: String, group_gone: bool) -> Self {
        #[cfg(not(any(target_os = "macos", test)))]
        let _ = group_gone;
        Self {
            detail,
            #[cfg(any(target_os = "macos", test))]
            group_gone,
        }
    }
}

impl std::fmt::Display for CallbackError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.detail)
    }
}

pub(super) struct CallbackResult {
    pub(super) code: i32,
    #[cfg(any(target_os = "macos", test))]
    pub(super) group_gone: bool,
}

impl CallbackResult {
    fn new(code: i32, group_gone: bool) -> Self {
        #[cfg(not(any(target_os = "macos", test)))]
        let _ = group_gone;
        Self {
            code,
            #[cfg(any(target_os = "macos", test))]
            group_gone,
        }
    }
}

pub(super) fn run_callback(
    command: &mut Command,
    supervision: Supervision,
    on_spawn: impl FnOnce(u32) -> Result<(), String>,
) -> Result<CallbackResult, CallbackError> {
    if let Some(signal) = interruption() {
        return Ok(CallbackResult::new(128 + signal, true));
    }

    let terminal = match supervision {
        Supervision::Ram => Terminal::foreground(),
        Supervision::Ssd => None,
    };
    if let Some(terminal) = &terminal {
        terminal.give_on_exec(command);
    }
    let mut child = match command.process_group(0).spawn() {
        Ok(child) => child,
        Err(error) => {
            super::report::note(
                super::Reason::CallbackStartFailed,
                &format!("{error}; the callback did not run"),
            );
            let signal = interruption();
            return Ok(CallbackResult::new(
                signal.map_or(127, |signal| 128 + signal),
                true,
            ));
        }
    };
    // Restored when this function returns, before any cleanup output.
    let _foreground = terminal.map(|terminal| terminal.give(child.id()));
    let group = child.id();
    if let Err(error) = on_spawn(group) {
        let stopped = terminate(&mut child, libc::SIGTERM, Instant::now());
        return Err(CallbackError::new(error, stopped.group_gone()));
    }

    // Registered before the first check below, so nothing is missed between
    // a check and the wait.
    let mut wake = Wake::new(&CANCELLATION);
    wake.child(child.id());
    let mut signalled_at: Option<Instant> = None;
    loop {
        if let Some(signal) = interruption() {
            return Ok(terminate(
                &mut child,
                signal,
                interruption_started().unwrap_or_else(Instant::now),
            ));
        }
        match group::exited_unreaped(child.id()) {
            Ok(Some(_)) => return Ok(finished(&mut child, supervision)),
            Ok(None) => {}
            Err(error) => {
                return Err(CallbackError::new(
                    format!("wait for the callback: {error}"),
                    false,
                ));
            }
        }
        // A stopped callback never finishes on its own, and nothing here
        // would resume it.
        if supervision == Supervision::Ram
            && let Ok(Some(stop)) = group::job_control_stop(child.id())
        {
            super::report::note(
                super::Reason::CallbackJobControlStop,
                &format!(
                    "the callback stopped on job-control signal {stop} and nothing would resume it; stopping its process group {}",
                    child.id()
                ),
            );
            let result = terminate(&mut child, libc::SIGTERM, Instant::now());
            return Ok(CallbackResult::new(128 + stop, result.group_gone()));
        }
        // A stop takes effect shortly after the signal that woke this wait.
        let check = match signalled_at {
            Some(at) if at.elapsed() < AFTER_SIGNAL => POLL_INTERVAL,
            _ => STOP_CHECK,
        };
        if wake.wait(check) {
            signalled_at = Some(Instant::now());
        }
    }
}

/// The callback's leader exited. On RAM, members it left in the group still
/// use the volume: stop them. On SSD, wait briefly and let them run.
fn finished(child: &mut Child, supervision: Supervision) -> CallbackResult {
    let started = Instant::now();
    let gone = match supervision {
        Supervision::Ram => {
            if let Ok(leader) = i32::try_from(child.id())
                && !matches!(group::other_members(leader, no_adoption), Ok(false))
            {
                let _ = group::send(leader, libc::SIGTERM);
                let _ = group::send(leader, libc::SIGCONT);
            }
            await_group(child, Some(started + STOP_GRACE), started + STOP_DEADLINE)
        }
        Supervision::Ssd => await_group(child, None, started + SSD_EXIT_GRACE),
    };
    let status = match child.try_wait() {
        Ok(Some(status)) => status,
        _ => return CallbackResult::new(1, gone),
    };
    let received = interruption().or_else(|| {
        status
            .signal()
            .filter(|signal| CANCELLATION.contains(signal))
    });
    CallbackResult::new(
        received.map_or_else(
            || {
                status
                    .code()
                    .unwrap_or_else(|| 128 + status.signal().unwrap_or(0))
            },
            |signal| 128 + signal,
        ),
        gone,
    )
}

fn terminate(child: &mut Child, signal: i32, started: Instant) -> CallbackResult {
    if let Ok(leader) = i32::try_from(child.id()) {
        let _ = group::send(leader, signal);
        // A stopped member takes the signal only once continued.
        let _ = group::send(leader, libc::SIGCONT);
    }
    let gone = await_group(child, Some(started + STOP_GRACE), started + STOP_DEADLINE);
    CallbackResult::new(128 + signal, gone)
}

impl CallbackResult {
    fn group_gone(&self) -> bool {
        #[cfg(any(target_os = "macos", test))]
        return self.group_gone;
        #[cfg(not(any(target_os = "macos", test)))]
        false
    }
}

/// Have the callback write its process group into `file` before exec. A
/// supervisor that dies between spawn and recording the group still leaves
/// the group for a reaper to observe. The descriptor closes on exec.
#[cfg(any(target_os = "macos", test))]
pub(super) fn announce_group(command: &mut Command, file: std::fs::File) {
    use std::os::fd::AsRawFd;
    // SAFETY: only async-signal-safe calls, no allocation. The closure owns
    // `file`, so the descriptor stays open until the command is dropped.
    unsafe {
        command.pre_exec(move || {
            let mut digits = [0u8; 12];
            let mut at = digits.len() - 1;
            digits[at] = b'\n';
            let mut group = libc::getpgrp() as u32;
            loop {
                at -= 1;
                digits[at] = b'0' + (group % 10) as u8;
                group /= 10;
                if group == 0 {
                    break;
                }
            }
            let bytes = &digits[at..];
            if libc::write(file.as_raw_fd(), bytes.as_ptr().cast(), bytes.len())
                != bytes.len() as isize
            {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
}

/// The controlling terminal, when this process's group has it in the
/// foreground. The callback runs in its own group; without the foreground,
/// reading the terminal would stop it with SIGTTIN.
struct Terminal {
    fd: libc::c_int,
    owner: libc::pid_t,
}

/// Gives the foreground back to this process's group when dropped.
struct Foreground(Terminal);

impl Terminal {
    fn foreground() -> Option<Self> {
        let owner = unsafe { libc::getpgrp() };
        (0..=2)
            .find(|fd| unsafe { libc::isatty(*fd) == 1 && libc::tcgetpgrp(*fd) == owner })
            .map(|fd| Self { fd, owner })
    }

    /// The callback takes the foreground before exec, so its first read
    /// cannot race the parent's handover.
    fn give_on_exec(&self, command: &mut Command) {
        let fd = self.fd;
        // SAFETY: only async-signal-safe calls, no allocation.
        unsafe {
            command.pre_exec(move || {
                set_foreground(fd, libc::getpgrp());
                Ok(())
            });
        }
    }

    fn give(self, group: u32) -> Foreground {
        if let Ok(group) = libc::pid_t::try_from(group) {
            set_foreground(self.fd, group);
        }
        Foreground(self)
    }
}

impl Drop for Foreground {
    fn drop(&mut self) {
        set_foreground(self.0.fd, self.0.owner);
    }
}

/// tcsetpgrp from a background group raises SIGTTOU unless it is blocked.
fn set_foreground(fd: libc::c_int, group: libc::pid_t) {
    unsafe {
        let mut blocked: libc::sigset_t = std::mem::zeroed();
        let mut previous: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut blocked);
        libc::sigaddset(&mut blocked, libc::SIGTTOU);
        libc::sigprocmask(libc::SIG_BLOCK, &blocked, &mut previous);
        libc::tcsetpgrp(fd, group);
        libc::sigprocmask(libc::SIG_SETMASK, &previous, std::ptr::null_mut());
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    #[test]
    fn disk_operation_has_its_own_group_and_preserves_output() {
        let output = disk_command(
            "/bin/sh",
            &[
                "-c".as_ref(),
                OsStr::new("ps -o pgid= -p $$; printf '%s\n' $$; printf diagnostic >&2; exit 7"),
            ],
            Operation::Observe,
            Deadline::after(Duration::from_secs(4)),
        )
        .unwrap();

        let stdout = String::from_utf8(output.stdout).unwrap();
        let mut ids = stdout.split_whitespace();
        let group = ids.next().expect("operation PGID");
        assert_eq!(Some(group), ids.next(), "PGID must equal the operation PID");
        assert_eq!(output.status.code(), Some(7));
        assert_eq!(output.stderr, b"diagnostic");
    }

    #[test]
    fn disk_timeout_keeps_diagnostics_and_marks_mutation_unconfirmed() {
        let started = Instant::now();
        let error = disk_command(
            "/bin/sh",
            &["-c".as_ref(), "printf started >&2; exec sleep 4".as_ref()],
            Operation::Mutate,
            Deadline::at_instant(started + Duration::from_secs(1)),
        )
        .unwrap_err();

        let DiskCommandError::Unconfirmed(error) = error else {
            panic!("a timed-out command is unconfirmed: {error:?}");
        };
        assert!(
            error.contains("disk operation timed out: started"),
            "{error}"
        );
        assert!(started.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn callback_publishes_group_and_preserves_nonzero_exit() {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", "exit 17"]);
        let mut group = None;
        let result = run_callback(&mut command, Supervision::Ram, |pgid| {
            group = Some(pgid);
            Ok(())
        })
        .unwrap();

        assert_eq!(result.code, 17);
        assert!(result.group_gone);
        assert!(group_gone(group.expect("published callback group")));
    }

    #[test]
    fn failed_exec_does_not_publish_a_group() {
        let mut command = Command::new("fixture-command-that-does-not-exist-0fc4d6");
        let result = run_callback(&mut command, Supervision::Ram, |_| {
            panic!("exec must fail before callback")
        })
        .unwrap();
        assert_eq!(result.code, 127);
        assert!(result.group_gone);
    }

    fn alive(pid: i32) -> bool {
        unsafe { libc::kill(pid, 0) == 0 }
    }

    #[test]
    fn interrupted_callback_kills_a_member_that_joined_after_the_first_kill() {
        use crate::process::group::observer;
        use std::sync::{Arc, Mutex};
        let mut command = Command::new("/bin/sleep");
        command.arg("30").process_group(0);
        // Ignore TERM before exec, so only SIGKILL can stop the leader.
        unsafe {
            command.pre_exec(|| {
                libc::signal(libc::SIGTERM, libc::SIG_IGN);
                Ok(())
            });
        }
        let mut child = command.spawn().unwrap();
        let late = Arc::new(Mutex::new(None));
        let joined = Arc::clone(&late);
        let observing = observer::install(move |group, signal| {
            let mut joined = joined.lock().unwrap();
            if signal != libc::SIGKILL || joined.is_some() {
                return false;
            }
            assert_eq!(unsafe { libc::kill(-group, libc::SIGKILL) }, 0);
            *joined = Some(observer::join_late(group));
            true
        });
        // The grace has already passed: escalate at once.
        let result = terminate(&mut child, libc::SIGTERM, Instant::now() - STOP_GRACE);
        drop(observing);
        let late = late.lock().unwrap().expect("late member joined");
        let survived = alive(late);
        if survived {
            unsafe { libc::kill(late, libc::SIGKILL) };
        }
        assert!(!survived, "late member escaped the stop");
        assert!(result.group_gone);
    }

    #[test]
    fn a_group_gone_after_the_first_signal_ends_the_stop_at_once() {
        let mut child = Command::new("/bin/sh")
            .args(["-c", "exec /bin/sleep 30"])
            .process_group(0)
            .spawn()
            .unwrap();
        let started = Instant::now();
        let result = terminate(&mut child, libc::SIGTERM, started);
        assert!(result.group_gone);
        assert!(
            started.elapsed() < STOP_GRACE / 2,
            "waited {:?} for a group that was already gone",
            started.elapsed()
        );
    }

    #[test]
    fn members_left_after_a_normal_exit_are_stopped() {
        let mut command = Command::new("/bin/sh");
        command.args([
            "-c",
            "/bin/sleep 30 </dev/null >/dev/null 2>&1 & echo $! > \"$1\"; exit 0",
            "callback",
        ]);
        let root = tempfile::tempdir().unwrap();
        let pid_file = root.path().join("member");
        command.arg(&pid_file);
        let result = run_callback(&mut command, Supervision::Ram, |_| Ok(())).unwrap();
        let member: i32 = std::fs::read_to_string(&pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let survived = alive(member);
        if survived {
            unsafe { libc::kill(member, libc::SIGKILL) };
        }
        assert_eq!(result.code, 0);
        assert!(result.group_gone, "the left member was not stopped");
        assert!(!survived);
    }

    /// Run `script` as an SSD or RAM callback that leaves a member behind,
    /// and say whether the member was still running when it returned.
    fn member_survives(supervision: Supervision) -> (CallbackResult, bool) {
        let root = tempfile::tempdir().unwrap();
        let pid_file = root.path().join("member");
        let mut command = Command::new("/bin/sh");
        command.args([
            "-c",
            "/bin/sleep 30 </dev/null >/dev/null 2>&1 & echo $! > \"$1\"; exit 0",
            "callback",
        ]);
        command.arg(&pid_file);
        let result = run_callback(&mut command, supervision, |_| Ok(())).unwrap();
        let member: i32 = std::fs::read_to_string(&pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let survived = alive(member);
        unsafe { libc::kill(member, libc::SIGKILL) };
        (result, survived)
    }

    #[test]
    fn an_ssd_callback_leaves_its_members_running_as_before() {
        let started = Instant::now();
        let (result, survived) = member_survives(Supervision::Ssd);
        assert_eq!(result.code, 0);
        assert!(survived, "an SSD callback's member was stopped");
        assert!(!result.group_gone);
        assert!(started.elapsed() < STOP_GRACE, "{:?}", started.elapsed());
    }

    #[test]
    fn a_ram_callback_has_its_members_stopped_before_the_volume_goes() {
        let (result, survived) = member_survives(Supervision::Ram);
        assert_eq!(result.code, 0);
        assert!(!survived);
        assert!(result.group_gone);
    }

    #[test]
    fn a_failed_start_record_stops_the_callback_and_says_its_group_is_gone() {
        let mut command = Command::new("/bin/sleep");
        command.arg("30");
        let error = run_callback(&mut command, Supervision::Ram, |_| {
            Err("record failed".into())
        })
        .err()
        .expect("a failed record fails the supervision");
        assert_eq!(error.detail, "record failed");
        assert!(
            error.group_gone,
            "the stopped group was reported as present"
        );
    }

    #[test]
    fn a_ram_callback_reading_the_terminal_gets_the_foreground() {
        use std::io::Write;
        use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
        const CHILD: &str = "RUN_TEST_RAMDISK_TERMINAL_FIXTURE";
        if std::env::var_os(CHILD).is_some() {
            install_signal_handlers().unwrap();
            let mut command = Command::new("/bin/sh");
            command.args(["-c", r#"read line; printf 'got:%s\n' "$line""#]);
            let result = run_callback(&mut command, Supervision::Ram, |_| Ok(())).unwrap();
            assert_eq!(result.code, 0);
            return;
        }

        let (master, slave) = unsafe {
            let mut master = 0;
            let mut slave = 0;
            assert_eq!(
                libc::openpty(
                    &mut master,
                    &mut slave,
                    std::ptr::null_mut(),
                    std::ptr::null_mut::<libc::termios>() as _,
                    std::ptr::null_mut::<libc::winsize>() as _,
                ),
                0
            );
            (
                std::fs::File::from(OwnedFd::from_raw_fd(master)),
                OwnedFd::from_raw_fd(slave),
            )
        };
        let terminal = slave.as_raw_fd();
        let mut command = super::super::rerun_test(
            module_path!(),
            "a_ram_callback_reading_the_terminal_gets_the_foreground",
        );
        command
            .env(CHILD, "1")
            .stdin(Stdio::from(slave.try_clone().unwrap()))
            .stdout(Stdio::from(slave.try_clone().unwrap()))
            .stderr(Stdio::from(slave.try_clone().unwrap()));
        unsafe {
            // A login shell's job: session leader, terminal in the foreground.
            command.pre_exec(move || {
                if libc::setsid() < 0 || libc::ioctl(terminal, libc::TIOCSCTTY as _, 0) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut fixture = command.spawn().unwrap();
        drop(slave);
        (&master).write_all(b"hello\n").unwrap();
        let mut output = CapturedPipe::new(master).unwrap();
        let deadline = Instant::now() + Duration::from_secs(4);
        let status = loop {
            let _ = output.read_chunk();
            if let Some(status) = fixture.try_wait().unwrap() {
                break status;
            }
            if Instant::now() >= deadline {
                let _ = fixture.kill();
                let _ = fixture.wait();
                panic!(
                    "callback stalled on the terminal: {}",
                    String::from_utf8_lossy(&output.bytes)
                );
            }
            thread::sleep(POLL_INTERVAL);
        };
        while matches!(output.read_chunk(), Ok(true)) {}
        let seen = String::from_utf8_lossy(&output.bytes);
        assert!(status.success(), "{status:?}: {seen}");
        assert!(seen.contains("got:hello"), "{seen}");
    }

    // Runs in its own process under nextest; it records a signal process-wide.
    #[test]
    fn a_cancellation_stops_an_observation_but_lets_a_mutation_finish() {
        let run = |operation| {
            install_signal_handlers().unwrap();
            let signal = thread::spawn(|| {
                thread::sleep(Duration::from_millis(100));
                unsafe { libc::kill(libc::getpid(), libc::SIGTERM) };
            });
            let started = Instant::now();
            let result = disk_command(
                "/bin/sh",
                &["-c".as_ref(), "/bin/sleep 0.5; printf done".as_ref()],
                operation,
                Deadline::after(Duration::from_secs(4)),
            );
            signal.join().unwrap();
            (result, started.elapsed())
        };

        let (observed, elapsed) = run(Operation::Observe);
        assert!(
            matches!(&observed, Err(DiskCommandError::Unconfirmed(error)) if error.contains("interrupted")),
            "{observed:?}"
        );
        assert!(elapsed < Duration::from_millis(450), "{elapsed:?}");

        let (mutated, elapsed) = run(Operation::Mutate);
        assert_eq!(mutated.unwrap().stdout, b"done", "a mutation was cut short");
        assert!(elapsed >= Duration::from_millis(500), "{elapsed:?}");
    }

    #[test]
    fn disk_operation_waits_briefly_for_a_short_lived_descendant() {
        let output = disk_command(
            "/bin/sh",
            &[
                "-c".as_ref(),
                "/bin/sleep 0.2 </dev/null >/dev/null 2>&1 & exit 3".as_ref(),
            ],
            Operation::Observe,
            Deadline::after(Duration::from_secs(4)),
        )
        .unwrap();
        assert_eq!(output.status.code(), Some(3));
    }

    #[test]
    fn a_job_control_stop_ends_the_callback_with_its_signal() {
        let (sender, receiver) = std::sync::mpsc::channel();
        let (group_sender, group_receiver) = std::sync::mpsc::channel();
        thread::spawn(move || {
            let mut command = Command::new("/bin/sh");
            command.args(["-c", "kill -TSTP $$; exit 0"]);
            let result = run_callback(&mut command, Supervision::Ram, |group| {
                group_sender.send(group).unwrap();
                Ok(())
            });
            let _ = sender.send(result.map(|result| (result.code, result.group_gone)));
        });
        let group = group_receiver.recv().unwrap() as i32;
        let outcome = receiver.recv_timeout(Duration::from_secs(4));
        if outcome.is_err() {
            unsafe { libc::kill(-group, libc::SIGKILL) };
        }
        let (code, gone) = outcome
            .expect("the supervisor kept waiting for a stopped callback")
            .unwrap();
        assert_eq!(code, 128 + libc::SIGTSTP);
        assert!(gone);
    }

    #[test]
    fn callback_ignoring_term_is_stopped_and_reports_original_signal() {
        const CHILD: &str = "RUN_TEST_RAMDISK_TERMINATION_FIXTURE";
        const READY: &str = "callback-awaiting-signal";
        if std::env::var_os(CHILD).is_some() {
            install_signal_handlers().unwrap();
            let mut command = Command::new("/bin/sh");
            command.args([
                "-c",
                "trap '' TERM; printf '%s\n' \"$1\"; exec /bin/sleep 8",
                "callback",
                READY,
            ]);
            let result = run_callback(&mut command, Supervision::Ram, |_| Ok(())).unwrap();
            assert_eq!(result.code, 128 + libc::SIGTERM);
            assert!(result.group_gone);
            return;
        }

        let mut fixture = super::super::rerun_test(
            module_path!(),
            "callback_ignoring_term_is_stopped_and_reports_original_signal",
        )
        .env(CHILD, "1")
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
        let mut stdout = CapturedPipe::new(fixture.stdout.take().unwrap()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(4);
        while !String::from_utf8_lossy(&stdout.bytes).contains(READY) {
            stdout.read_chunk().unwrap();
            if stdout.done || Instant::now() >= deadline {
                let _ = fixture.kill();
                let _ = fixture.wait();
                panic!(
                    "callback fixture did not start: {}",
                    String::from_utf8_lossy(&stdout.bytes)
                );
            }
            thread::sleep(POLL_INTERVAL);
        }
        assert_eq!(unsafe { libc::kill(fixture.id() as i32, libc::SIGTERM) }, 0);
        let stop_deadline = Instant::now() + Duration::from_millis(3900);
        loop {
            if let Some(status) = fixture.try_wait().unwrap() {
                assert!(status.success(), "{status}");
                break;
            }
            if Instant::now() >= stop_deadline {
                let _ = fixture.kill();
                let _ = fixture.wait();
                panic!("callback fixture did not stop within its cancellation budget");
            }
            thread::sleep(POLL_INTERVAL);
        }
    }
}
