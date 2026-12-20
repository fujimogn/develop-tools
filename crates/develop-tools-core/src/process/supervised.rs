//! 子 process とその子孫を、まとめて止められる形で起こす部品。
//!
//! [`spawn`] は Unix では子に自分の process group を持たせ（止めるのは [`super::group`] と
//! `develop-core::process` の待ち方）、Windows では child-tree の `Tree`（Job Object）に入れて
//! 起こす。Windows の子は止めた状態で起き、job に入ってから動くので、job の外に孫は生まれない。
//! 呼び出し側は OS を問わず同じ形で [`SupervisedChild`] を受け取り、`Child` として pipe や
//! `id` を使ってから待ち方へ渡す。

use std::io;
use std::ops::{Deref, DerefMut};
#[cfg(windows)]
use std::process::ExitStatus;
use std::process::{Child, Command};
#[cfg(windows)]
use std::time::Duration;

/// 子と、子孫を止めるための持ち物。`Child` として読み書きできる。
///
/// Unix では子の PID が process group を表すので子だけを持つ。Windows では child-tree の
/// `Tree` も持ち、drop すると木に残った process を止める（kill on close）。手放すのは
/// [`wait_or_terminate`] が正常終了を見たときだけ。
pub struct SupervisedChild {
    child: Child,
    #[cfg(windows)]
    tree: child_tree::Tree,
}

/// `command` を、子孫ごと止められる形で起こす。
///
/// Unix は `process_group(0)` で子に自分の group を持たせる。Windows は child-tree が子を
/// 止めた状態で起こして job に入れてから動かす（`command` に置いた creation flags は
/// child-tree の物に置き換わる）。
pub fn spawn(command: &mut Command) -> io::Result<SupervisedChild> {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0).spawn().map(SupervisedChild::from)
    }
    #[cfg(windows)]
    {
        let (child, tree) = child_tree::spawn(command)?;
        Ok(SupervisedChild { child, tree })
    }
}

/// Unix で呼び出し側が自分で起こした子。`process_group(0)` で起こしていれば、その group ごと
/// 止める。そうでなければ子だけを止める（呼び出し側の group は止めない）。
#[cfg(unix)]
impl From<Child> for SupervisedChild {
    fn from(child: Child) -> Self {
        Self { child }
    }
}

impl SupervisedChild {
    /// 子だけを取り出す。Unix の待ち方は子の PID で group を引く。
    #[cfg(unix)]
    pub fn into_child(self) -> Child {
        self.child
    }
}

impl Deref for SupervisedChild {
    type Target = Child;

    fn deref(&self) -> &Child {
        &self.child
    }
}

impl DerefMut for SupervisedChild {
    fn deref_mut(&mut self) -> &mut Child {
        &mut self.child
    }
}

/// 子を `remaining()` まで待ち、時間切れなら木ごと止めて子を回収する。
///
/// 時間内に終われば終了の値、時間切れは `Ok(None)`。子が時間内に終わったとき、木に残った
/// 子孫は `stop_on_exit` が真なら止め（継いだ pipe を子孫が握り続けない）、偽なら手放して
/// 動かしたままにする（std の `Child` を drop したのと同じ）。`reap_budget` は止めた後に子を
/// 回収する待ちの上限で、越えたら `ErrorKind::TimedOut`。Unix の `develop-core::process` の
/// `wait_group` と同じ約束。
///
/// 待ちは child-tree の `Tree::wait_timeout`（子の終わりで起きる）で、別 thread を起こさない。
#[cfg(windows)]
pub fn wait_or_terminate(
    supervised: SupervisedChild,
    remaining: impl FnOnce() -> Duration,
    stop_on_exit: bool,
    reap_budget: Option<Duration>,
) -> io::Result<Option<ExitStatus>> {
    // 途中で失敗して `tree` が drop されると、木に残った process は止まる。
    let SupervisedChild {
        mut child,
        mut tree,
    } = supervised;
    if let Some(status) = tree.wait_timeout(&mut child, remaining())? {
        // 子はもう回収してあるので、残りを待たずに返す。Unix と同じく、ここでの失敗は終了の
        // 値を隠さない: 止められなければ `tree` の drop が止め、手放せなければ返った木の drop
        // が止める（child-tree 0.1 と同じ挙動に落ちる）。
        if stop_on_exit {
            let _ = tree.kill();
        } else {
            let _ = tree.detach();
        }
        return Ok(Some(status));
    }
    tree.kill()?;
    // `Duration::MAX` は child-tree では上限なしの待ち。
    let budget = reap_budget.unwrap_or(Duration::MAX);
    match tree.wait_timeout(&mut child, budget)? {
        Some(_) => Ok(None),
        None => Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "child reap timed out",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Stdio;
    #[cfg(windows)]
    use std::time::Instant;

    #[cfg(unix)]
    #[test]
    fn a_spawned_child_leads_its_own_process_group() {
        let mut command = Command::new("sleep");
        command.arg("5").stdin(Stdio::null());
        let mut child = spawn(&mut command).unwrap();
        let pid = child.id() as libc::pid_t;
        // SAFETY: getpgid only reads the group of our unreaped child.
        let group = unsafe { libc::getpgid(pid) };
        let _ = child.kill();
        let _ = child.wait();
        assert_eq!(group, pid);
    }

    #[cfg(windows)]
    const ROLE: &str = "DEVELOP_TOOLS_CORE_SUPERVISED_TEST_ROLE";
    #[cfg(windows)]
    const PID_FILE: &str = "DEVELOP_TOOLS_CORE_SUPERVISED_TEST_PID_FILE";

    /// この試験の binary を子として起こす。子は `role` の動きをする。
    #[cfg(windows)]
    fn helper(role: &str, pid_file: &std::path::Path) -> Command {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "--exact",
                "process::supervised::tests::helper_role",
                "--nocapture",
            ])
            .env(ROLE, role)
            .env(PID_FILE, pid_file)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        command
    }

    /// 子として起こされたときだけ働く。親として流れたときは何もしない。
    #[cfg(windows)]
    #[test]
    fn helper_role() {
        let Some(role) = std::env::var_os(ROLE) else {
            return;
        };
        let pid_file = std::path::PathBuf::from(std::env::var_os(PID_FILE).unwrap());
        let start_grandchild = || {
            // 孫は std の spawn で起こす（job の中の子が起こす物は job に入る）。
            let grandchild = helper("sleeper", &pid_file).spawn().unwrap();
            std::fs::write(&pid_file, grandchild.id().to_string()).unwrap();
        };
        match role.to_str().unwrap() {
            "parent" => {
                start_grandchild();
                std::thread::sleep(Duration::from_secs(60));
            }
            "parent_exits" => {
                start_grandchild();
                std::process::exit(0);
            }
            "sleeper" => std::thread::sleep(Duration::from_secs(60)),
            "exit7" => std::process::exit(7),
            other => panic!("unknown role {other}"),
        }
    }

    #[cfg(windows)]
    fn alive(pid: u32) -> bool {
        crate::process::is_running(i32::try_from(pid).unwrap())
    }

    #[cfg(windows)]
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

    #[cfg(windows)]
    fn assert_stops(pid: u32, what: &str) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while alive(pid) {
            assert!(Instant::now() < deadline, "{what} survived");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// 正常終了の後も、手放した孫が `held` の間は生きていることを確かめ、最後に止める。
    #[cfg(windows)]
    fn assert_left_running(pid: u32, what: &str) {
        let held = Instant::now() + Duration::from_secs(1);
        while Instant::now() < held {
            assert!(alive(pid), "{what} was stopped");
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = Command::new("taskkill")
            .args(["/F", "/PID", &pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }

    #[cfg(windows)]
    #[test]
    fn a_timeout_stops_the_child_and_its_grandchild() {
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("grandchild.pid");
        let child = spawn(&mut helper("parent", &pid_file)).unwrap();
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
        assert_stops(grandchild, "grandchild of a timed-out child");
    }

    #[cfg(windows)]
    #[test]
    fn an_exit_within_the_deadline_returns_its_code() {
        let dir = tempfile::tempdir().unwrap();
        let child = spawn(&mut helper("exit7", &dir.path().join("unused"))).unwrap();
        let status = wait_or_terminate(child, || Duration::from_secs(30), false, None)
            .unwrap()
            .expect("exited in time");
        assert_eq!(status.code(), Some(7));
    }

    #[cfg(windows)]
    #[test]
    fn an_exit_within_the_deadline_leaves_the_grandchild_running() {
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("grandchild.pid");
        let child = spawn(&mut helper("parent_exits", &pid_file)).unwrap();
        let status = wait_or_terminate(child, || Duration::from_secs(30), false, None)
            .unwrap()
            .expect("exited in time");
        assert_eq!(status.code(), Some(0));
        assert_left_running(wait_for_pid(&pid_file), "grandchild left by the child");
    }

    #[cfg(windows)]
    #[test]
    fn stop_on_exit_stops_the_grandchild_a_finished_child_left() {
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("grandchild.pid");
        let child = spawn(&mut helper("parent_exits", &pid_file)).unwrap();
        let status = wait_or_terminate(child, || Duration::from_secs(30), true, None)
            .unwrap()
            .expect("exited in time");
        assert_eq!(status.code(), Some(0));
        assert_stops(wait_for_pid(&pid_file), "grandchild left by the child");
    }

    #[cfg(windows)]
    #[test]
    fn a_reap_budget_bounds_the_wait_after_the_timeout() {
        let dir = tempfile::tempdir().unwrap();
        let child = spawn(&mut helper("sleeper", &dir.path().join("unused"))).unwrap();
        let result = wait_or_terminate(
            child,
            || Duration::from_millis(100),
            false,
            Some(Duration::from_secs(10)),
        )
        .unwrap();
        assert_eq!(
            result, None,
            "the deadline passed and the killed child was reaped"
        );
    }
}
