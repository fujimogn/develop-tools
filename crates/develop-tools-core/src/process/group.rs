//! Stopping a process group that this process created and still leads.
//!
//! run-heavy-check and run-test-ramdisk keep their own wait loops; both use
//! these parts so the OS knowledge (Darwin zombie groups, PGID reuse, late
//! forks) lives in one place.
//!
//! Every signal here targets a group whose leader the caller has not reaped.
//! An unreaped leader keeps the numeric PGID reserved, so a signal cannot reach
//! an unrelated group that recycled the number.

use std::io;

/// The calling thread's `errno`.
#[cfg(target_os = "linux")]
pub fn errno_location() -> *mut libc::c_int {
    unsafe { libc::__errno_location() }
}

/// The calling thread's `errno`.
#[cfg(target_os = "macos")]
pub fn errno_location() -> *mut libc::c_int {
    unsafe { libc::__error() }
}

fn checked(group: i32) -> io::Result<i32> {
    if group > 1 {
        Ok(group)
    } else {
        Err(io::Error::other("invalid process group"))
    }
}

/// Signal every member. A vanished group is not an error, and neither is a
/// Darwin group whose members are all zombies (EPERM): the cancellation and its
/// deadline stay with the caller, and only [`stopped`] may release it.
pub fn send(group: i32, signal: i32) -> io::Result<()> {
    let group = checked(group)?;
    #[cfg(test)]
    if observer::intercept(group, signal) {
        return Ok(());
    }
    if unsafe { libc::kill(-group, signal) } == 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    match error.raw_os_error() {
        Some(libc::ESRCH) => Ok(()),
        #[cfg(target_os = "macos")]
        Some(libc::EPERM) => Ok(()),
        _ => Err(error),
    }
}

/// Whether no member remains, zombies included. Darwin's killpg skips zombie
/// members and returns EPERM while init is still reaping them: that is
/// pending, never stopped.
pub fn stopped(group: i32) -> io::Result<bool> {
    let group = checked(group)?;
    if unsafe { libc::kill(-group, 0) } == 0 {
        return Ok(false);
    }
    let error = io::Error::last_os_error();
    match error.raw_os_error() {
        Some(libc::ESRCH) => Ok(true),
        #[cfg(target_os = "macos")]
        Some(libc::EPERM) => Ok(false),
        _ => Err(error),
    }
}

/// Whether the group has a member other than its leader `group`.
///
/// On Linux, `adopt` sees each candidate PID before its group is read and
/// returns true when it reaped that PID (a subreaper's adopted orphan). Darwin
/// lists the group directly and never calls `adopt`.
#[cfg(target_os = "linux")]
pub fn other_members(
    group: i32,
    mut adopt: impl FnMut(i32) -> io::Result<bool>,
) -> io::Result<bool> {
    // Linux killpg(0) also sees zombies, so it cannot distinguish the
    // retained leader from the rest.
    let group = checked(group)?;
    let mut other_members = false;
    for entry in std::fs::read_dir("/proc")? {
        let entry = entry?;
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<i32>().ok())
            .filter(|pid| *pid > 0 && *pid != group)
        else {
            continue;
        };
        if adopt(pid)? || other_members {
            continue;
        }
        let observed = unsafe { libc::getpgid(pid) };
        if observed == group {
            other_members = true;
        } else if observed < 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(libc::ESRCH) {
                return Err(error);
            }
        }
    }
    Ok(other_members)
}

/// Whether the group has a member other than its leader `group`.
///
/// On Linux, `adopt` sees each candidate PID before its group is read and
/// returns true when it reaped that PID (a subreaper's adopted orphan). Darwin
/// lists the group directly and never calls `adopt`.
#[cfg(target_os = "macos")]
pub fn other_members(group: i32, adopt: impl FnMut(i32) -> io::Result<bool>) -> io::Result<bool> {
    // libproc.h's PROC_PGRP_ONLY. One entry distinct from the leader is
    // sufficient; a second slot prevents the leader alone hiding it.
    const PROC_PGRP_ONLY: u32 = 2;
    let _ = adopt;
    let group = checked(group)?;
    let mut pids = [0i32; 2];
    let size = std::mem::size_of_val(&pids);
    let bytes = unsafe {
        *errno_location() = 0;
        libc::proc_listpids(
            PROC_PGRP_ONLY,
            group as u32,
            pids.as_mut_ptr().cast(),
            size as i32,
        )
    };
    if bytes == 0 {
        let error = io::Error::last_os_error();
        if error.raw_os_error() != Some(0) {
            return Err(error);
        }
    }
    let bytes = usize::try_from(bytes).map_err(io::Error::other)?;
    if bytes > size || bytes % std::mem::size_of::<i32>() != 0 {
        return Err(io::Error::other("invalid process group listing size"));
    }
    Ok(pids[..bytes / std::mem::size_of::<i32>()]
        .iter()
        .any(|pid| *pid != group))
}

/// After SIGKILL, send it again while members other than the leader remain.
/// Returns whether any remained.
///
/// A process that a member is forking can join the group after the first
/// SIGKILL was delivered and escape it (macOS, under load). Call this on each
/// poll until the caller's existing deadline, and only while the leader is
/// still unreaped.
pub fn kill_survivors(group: i32, adopt: impl FnMut(i32) -> io::Result<bool>) -> io::Result<bool> {
    if other_members(group, adopt)? {
        send(group, libc::SIGKILL)?;
        return Ok(true);
    }
    Ok(false)
}

/// A child's exit observed without reaping it, so its PID (and the group it
/// leads) stays reserved. `Ok(None)` while it runs.
pub fn exited_unreaped(pid: u32) -> io::Result<Option<libc::siginfo_t>> {
    waitable(libc::P_PID, pid, libc::WEXITED).map(exited)
}

/// Like [`exited_unreaped`] for any child; heavy_check's subreaper reaps
/// adopted orphans with it.
pub fn any_exited_unreaped() -> io::Result<Option<libc::siginfo_t>> {
    waitable(libc::P_ALL, 0, libc::WEXITED).map(exited)
}

/// Darwin's waitid(WEXITED) also reports a stopped child. Treating that as an
/// exit would block the following reap until the child is continued.
fn exited(status: Option<libc::siginfo_t>) -> Option<libc::siginfo_t> {
    status.filter(|status| {
        [libc::CLD_EXITED, libc::CLD_KILLED, libc::CLD_DUMPED].contains(&status.si_code)
    })
}

/// A job-control stop (SIGTSTP, SIGTTIN or SIGTTOU) of the child, observed
/// without consuming it. A stop by SIGSTOP (a debugger) is not reported.
pub fn job_control_stop(pid: u32) -> io::Result<Option<i32>> {
    let Some(status) = waitable(libc::P_PID, pid, libc::WSTOPPED)? else {
        return Ok(None);
    };
    let signal = unsafe { status.si_status() };
    Ok((status.si_code == libc::CLD_STOPPED
        && [libc::SIGTSTP, libc::SIGTTIN, libc::SIGTTOU].contains(&signal))
    .then_some(signal))
}

fn waitable(
    idtype: libc::idtype_t,
    id: u32,
    event: libc::c_int,
) -> io::Result<Option<libc::siginfo_t>> {
    loop {
        let mut status: libc::siginfo_t = unsafe { std::mem::zeroed() };
        let flags = event | libc::WNOHANG | libc::WNOWAIT;
        if unsafe { libc::waitid(idtype, id as libc::id_t, &mut status, flags) } == 0 {
            return Ok((unsafe { status.si_pid() } != 0).then_some(status));
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

/// Test-only interception of [`send`] on the calling thread.
#[cfg(test)]
pub(crate) mod observer {
    use std::cell::RefCell;

    type Observer = Box<dyn FnMut(i32, i32) -> bool>;

    thread_local! {
        static OBSERVER: RefCell<Option<Observer>> = const { RefCell::new(None) };
    }

    /// Call `observe(group, signal)` before each send on this thread. Return
    /// true to skip the real send. Dropping the guard removes the observer.
    pub(crate) fn install(observe: impl FnMut(i32, i32) -> bool + 'static) -> Guard {
        OBSERVER.with_borrow_mut(|slot| *slot = Some(Box::new(observe)));
        Guard
    }

    pub(crate) struct Guard;

    impl Drop for Guard {
        fn drop(&mut self) {
            OBSERVER.with_borrow_mut(|slot| *slot = None);
        }
    }

    /// Join `group` with a process whose parent exits at once, so the test
    /// never has to reap it. Models a member that a dying process was forking
    /// when the group was signalled. Returns the joined PID.
    pub(crate) fn join_late(group: i32) -> i32 {
        use std::os::unix::process::CommandExt;
        let output = std::process::Command::new("/bin/sh")
            .args(["-c", "/bin/sleep 30 </dev/null >/dev/null 2>&1 & echo $!"])
            .process_group(group)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout)
            .unwrap()
            .trim()
            .parse()
            .unwrap()
    }

    pub(super) fn intercept(group: i32, signal: i32) -> bool {
        // Take the observer out so it may itself call send().
        let Some(mut observe) = OBSERVER.with_borrow_mut(Option::take) else {
            return false;
        };
        let skip = observe(group, signal);
        OBSERVER.with_borrow_mut(|slot| {
            if slot.is_none() {
                *slot = Some(observe);
            }
        });
        skip
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::process::CommandExt;
    use std::process::Command;

    #[test]
    fn zombie_leader_alone_is_pending_until_reaped() {
        let mut child = Command::new("/bin/sh")
            .args(["-c", "exit 0"])
            .process_group(0)
            .spawn()
            .unwrap();
        let group = child.id() as i32;
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        let observed = unsafe {
            libc::waitid(
                libc::P_PID,
                child.id(),
                &mut info,
                libc::WEXITED | libc::WNOWAIT,
            )
        };
        let pending = stopped(group);
        let others = other_members(group, |_| Ok(false));
        let term = send(group, libc::SIGTERM);
        child.wait().unwrap();
        assert_eq!(observed, 0);
        assert!(!pending.unwrap(), "unreaped group released early");
        assert!(!others.unwrap(), "the leader is not another member");
        assert!(term.is_ok(), "zombie TERM must remain pending: {term:?}");
        assert!(stopped(group).unwrap());
    }

    #[test]
    fn a_stopped_child_has_not_exited() {
        let mut child = Command::new("/bin/sh")
            .args(["-c", "kill -STOP $$; exit 0"])
            .process_group(0)
            .spawn()
            .unwrap();
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        // Wait for the stop without consuming it.
        let observed = unsafe {
            libc::waitid(
                libc::P_PID,
                child.id(),
                &mut info,
                libc::WSTOPPED | libc::WNOWAIT,
            )
        };
        let exited = exited_unreaped(child.id());
        unsafe { libc::kill(child.id() as i32, libc::SIGKILL) };
        child.wait().unwrap();
        assert_eq!(observed, 0);
        assert!(
            exited.unwrap().is_none(),
            "Darwin waitid(WEXITED) also reports stops; a stop is not an exit"
        );
    }

    #[test]
    fn invalid_groups_are_never_signalled() {
        for group in [-1, 0, 1] {
            assert!(send(group, 0).is_err());
            assert!(stopped(group).is_err());
        }
    }
}
