//! Windows の子 process の木を止める部品（Job Object）。
//!
//! Unix の [`super::group`] が process group で行う「時間切れで子と子孫をまとめて止める」を、
//! Windows では子を Job Object に入れて行う。`develop-core::process` の待ち方は Windows で
//! ここを使う。
//!
//! 子は spawn の直後に job へ入れる。入れる前に子が起こした孫は job の外に残る（std の
//! `Command` は子を止めた状態で起こせないため）。子が孫を起こすのは起動の後なので、実際には
//! spawn と job への登録の間に孫が生まれることは無い前提で扱う。

use std::io;
use std::os::windows::io::AsRawHandle;
use std::process::{Child, ExitStatus};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, TerminateJobObject,
};
use windows_sys::Win32::System::Threading::WaitForSingleObject;

/// 子 process の木を入れる job。drop しても中の process は止めない（止めるのは [`Job::terminate`]）。
pub struct Job(HANDLE);

// SAFETY: the job handle is owned by this value and the Win32 job calls are thread safe.
unsafe impl Send for Job {}
unsafe impl Sync for Job {}

impl Job {
    /// 名前の無い job を作る。
    pub fn new() -> io::Result<Self> {
        // SAFETY: null attributes and name create an unnamed job owned by this process.
        let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(handle))
    }

    /// `child` を job に入れる。以後に `child` が起こす process も job に入る。
    pub fn assign(&self, child: &Child) -> io::Result<()> {
        // SAFETY: both handles are valid; the child's handle is kept by its unreaped Child.
        if unsafe { AssignProcessToJobObject(self.0, child.as_raw_handle() as HANDLE) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// job の中の全 process を止める。
    pub fn terminate(&self) -> io::Result<()> {
        // SAFETY: the handle is a valid job handle owned by this value.
        if unsafe { TerminateJobObject(self.0, 1) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        // SAFETY: the handle is owned by this value and closed once.
        unsafe { CloseHandle(self.0) };
    }
}

/// `child` が終わるのを `timeout` まで待つ。`Ok(true)` は終わった、`Ok(false)` は時間切れ。
/// 子を回収（reap）しないので、呼び出し側は後で `Child::wait` で終了値を受け取る。
pub fn wait_exit(child: &Child, timeout: Duration) -> io::Result<bool> {
    let millis = u32::try_from(timeout.as_millis())
        .unwrap_or(u32::MAX - 1)
        .min(u32::MAX - 1);
    // SAFETY: the process handle is valid while the Child is owned by the caller.
    match unsafe { WaitForSingleObject(child.as_raw_handle() as HANDLE, millis) } {
        WAIT_OBJECT_0 => Ok(true),
        WAIT_TIMEOUT => Ok(false),
        _ => Err(io::Error::last_os_error()),
    }
}

/// 子を job に入れて `remaining()` まで待ち、時間切れなら job ごと止めて回収する。
///
/// `stop_on_exit` が真なら、子が時間内に終わっても job に残った子孫を止める（継いだ pipe を
/// 子孫が握り続けないため）。`reap_budget` は止めた後の回収の上限で、越えたら
/// `ErrorKind::TimedOut`。時間切れは `Ok(None)`。Unix の `develop-core::process` の
/// `wait_group` と同じ約束。
pub fn wait_or_terminate(
    mut child: Child,
    remaining: impl FnOnce() -> Duration,
    stop_on_exit: bool,
    reap_budget: Option<Duration>,
) -> io::Result<Option<ExitStatus>> {
    let job = match Job::new().and_then(|job| job.assign(&child).map(|()| job)) {
        Ok(job) => Some(job),
        Err(error) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(error);
        }
    };
    let exited = wait_exit(&child, remaining());
    let interrupted = !matches!(exited, Ok(true));
    if stop_on_exit || interrupted {
        if let Some(job) = &job {
            let _ = job.terminate();
        }
        if interrupted {
            let _ = child.kill();
        }
    }
    let status = match reap_budget {
        Some(budget) => reap_within(&mut child, budget)?,
        None => child.wait()?,
    };
    match exited {
        Ok(true) => Ok(Some(status)),
        Ok(false) => Ok(None),
        Err(error) => Err(error),
    }
}

fn reap_within(child: &mut Child, budget: Duration) -> io::Result<ExitStatus> {
    let started = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        let remaining = budget.saturating_sub(started.elapsed());
        if remaining.is_zero() {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "child reap timed out",
            ));
        }
        std::thread::sleep(remaining.min(Duration::from_millis(2)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};

    const ROLE: &str = "DEVELOP_TOOLS_CORE_JOB_TEST_ROLE";
    const PID_FILE: &str = "DEVELOP_TOOLS_CORE_JOB_TEST_PID_FILE";

    /// この試験の binary を子として起こす。子は `role` の動きをする。
    fn helper(role: &str, pid_file: &std::path::Path) -> Command {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", "process::job::tests::helper_role", "--nocapture"])
            .env(ROLE, role)
            .env(PID_FILE, pid_file)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        command
    }

    /// 子として起こされたときだけ働く。親として流れたときは何もしない。
    #[test]
    fn helper_role() {
        let Some(role) = std::env::var_os(ROLE) else {
            return;
        };
        let pid_file = std::path::PathBuf::from(std::env::var_os(PID_FILE).unwrap());
        match role.to_str().unwrap() {
            "parent" => {
                // 孫を起こして、その PID を残してから眠る。
                let grandchild = helper("sleeper", &pid_file).spawn().unwrap();
                std::fs::write(&pid_file, grandchild.id().to_string()).unwrap();
                std::thread::sleep(Duration::from_secs(60));
            }
            "sleeper" => std::thread::sleep(Duration::from_secs(60)),
            "exit7" => std::process::exit(7),
            other => panic!("unknown role {other}"),
        }
    }

    fn alive(pid: u32) -> bool {
        use windows_sys::Win32::System::Threading::{
            OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
        };
        // SAFETY: OpenProcess returns an owned handle or null; it is closed below.
        let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
        if handle.is_null() {
            return false;
        }
        let running = unsafe { WaitForSingleObject(handle, 0) } == WAIT_TIMEOUT;
        unsafe { CloseHandle(handle) };
        running
    }

    fn wait_for_pid(pid_file: &std::path::Path) -> u32 {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if let Ok(text) = std::fs::read_to_string(pid_file)
                && let Ok(pid) = text.trim().parse()
            {
                return pid;
            }
            assert!(Instant::now() < deadline, "grandchild never started");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn a_timeout_stops_the_child_and_its_grandchild() {
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("grandchild.pid");
        let child = helper("parent", &pid_file).spawn().unwrap();
        let child_pid = child.id();
        // 孫が起きるまで待ってから時間切れにする。
        let observed = pid_file.clone();
        let result = wait_or_terminate(
            child,
            move || {
                let _ = wait_for_pid(&observed);
                Duration::from_millis(200)
            },
            false,
            None,
        )
        .unwrap();
        let grandchild = wait_for_pid(&pid_file);
        assert_eq!(result, None, "the deadline passed");
        assert!(!alive(child_pid), "child survived the timeout");
        let deadline = Instant::now() + Duration::from_secs(10);
        while alive(grandchild) {
            assert!(Instant::now() < deadline, "grandchild survived the timeout");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn an_exit_within_the_deadline_returns_its_code() {
        let dir = tempfile::tempdir().unwrap();
        let child = helper("exit7", &dir.path().join("unused")).spawn().unwrap();
        let status = wait_or_terminate(child, || Duration::from_secs(30), true, None)
            .unwrap()
            .expect("exited in time");
        assert_eq!(status.code(), Some(7));
    }
}
