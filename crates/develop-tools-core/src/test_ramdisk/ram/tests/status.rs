//! `status` as another process sees it, at each stage of a run and after
//! each way a run can end badly.

use super::*;
use serde_json::Value;
use std::io::Read;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::sync::mpsc;

const PROBE_ROOT: &str = "RUN_TEST_RAMDISK_STATUS_PROBE_ROOT";
const BEGIN: &str = "status-probe-begin ";
const PROBE_LIMIT: Duration = Duration::from_secs(20);
const ANNOUNCE_LIMIT: Duration = Duration::from_secs(20);

/// Read the status of `root` from a separate process, as `run-test-ramdisk
/// status --json` would, with a disk on which every device is present.
fn status_elsewhere(root: &Path) -> (Value, i32) {
    let mut probe = rerun_test(module_path!(), "status_probe")
        .env(PROBE_ROOT, root)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    // A hung probe fails the test instead of holding the run's slot.
    let started = Instant::now();
    while probe.try_wait().unwrap().is_none() {
        if started.elapsed() > PROBE_LIMIT {
            let _ = probe.kill();
            panic!("status probe did not finish within {PROBE_LIMIT:?}");
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let output = probe.wait_with_output().unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    let line = stdout
        .lines()
        .find_map(|line| line.strip_prefix(BEGIN))
        .unwrap_or_else(|| panic!("status probe printed no status: {stdout}"));
    let probe: Value = serde_json::from_str(line).unwrap();
    (
        probe["status"].clone(),
        probe["exit"].as_i64().unwrap() as i32,
    )
}

#[test]
fn status_probe() {
    let Some(root) = std::env::var_os(PROBE_ROOT) else {
        return;
    };
    let status = super::super::status::collect(Path::new(&root), &FakeDisk::default()).unwrap();
    let probe = serde_json::json!({ "exit": status.exit_code(), "status": status });
    println!("{BEGIN}{probe}");
}

fn single(status: &Value) -> &Value {
    let entries = status["reservations"].as_array().unwrap();
    assert_eq!(entries.len(), 1, "{status:#}");
    &entries[0]
}

fn blocked_codes(status: &Value) -> Vec<&str> {
    status["blocked_by"]
        .as_array()
        .unwrap()
        .iter()
        .map(|block| block["code"].as_str().unwrap())
        .collect()
}

/// A pipe between this test and the callback: the callback inherits one end
/// by its number, and only this test holds the other.
///
/// Not a named FIFO: on Darwin a process blocked opening a FIFO can miss a
/// writer that opens and closes at once, and then waits for good (book: 4 of
/// 8000 such handoffs). A pipe has no open to miss. And when this test ends
/// in any way, its end closes, so a callback waiting on it finishes instead
/// of outliving the test.
struct Handoff {
    kept: std::fs::File,
    inherited: OwnedFd,
}

impl Handoff {
    /// The callback reads `inherited`; this test writes `kept`.
    fn to_callback() -> Self {
        let (read, write) = pipe();
        Self::keep(write, read)
    }

    /// The callback writes `inherited`; this test reads `kept`.
    fn from_callback() -> Self {
        let (read, write) = pipe();
        Self::keep(read, write)
    }

    fn keep(kept: OwnedFd, inherited: OwnedFd) -> Self {
        // Set before this test starts any process, so none inherits it.
        assert_eq!(
            unsafe { libc::fcntl(kept.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) },
            0
        );
        Self {
            kept: kept.into(),
            inherited,
        }
    }

    /// The descriptor number the callback uses.
    fn fd(&self) -> i32 {
        self.inherited.as_raw_fd()
    }

    /// Wait until the callback has written `expected`, failing the test
    /// instead of waiting for good.
    fn expect(&mut self, expected: &[u8]) {
        let mut ready = libc::pollfd {
            fd: self.kept.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let limit = ANNOUNCE_LIMIT.as_millis() as libc::c_int;
        assert_eq!(
            unsafe { libc::poll(&mut ready, 1, limit) },
            1,
            "the callback did not announce itself within {ANNOUNCE_LIMIT:?}"
        );
        // One write of at most PIPE_BUF bytes arrives whole.
        let mut announced = vec![0; expected.len()];
        self.kept.read_exact(&mut announced).unwrap();
        assert_eq!(announced, expected);
    }
}

/// The read and write ends, both inherited by processes this test starts
/// until [`Handoff::keep`] closes one on exec.
fn pipe() -> (OwnedFd, OwnedFd) {
    let mut fds = [0; 2];
    assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
    unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) }
}

/// Assert a live run's entry at `stage`, as seen from another process.
fn expect_live(root: &Path, stage: &str, mutation_pending: bool) -> Value {
    let (status, code) = status_elsewhere(root);
    let entry = single(&status);
    assert_eq!(entry["stage"], stage, "{status:#}");
    assert_eq!(entry["standing"], "live", "{status:#}");
    assert_eq!(entry["owner"]["alive"], true, "{status:#}");
    assert_eq!(entry["mutation_pending"], mutation_pending, "{status:#}");
    assert_eq!(entry["next_run"], "keeps", "{status:#}");
    assert_eq!(
        blocked_codes(&status).contains(&"reservation_pending"),
        mutation_pending,
        "{status:#}"
    );
    assert_eq!(code, 0, "a live run is not a leftover");
    status
}

#[test]
fn another_process_sees_each_stage_of_a_run() {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("state");
    let (mut notice, go) = (Handoff::from_callback(), Handoff::to_callback());
    let (entered_tx, entered) = mpsc::channel();
    let (proceed, proceed_rx) = mpsc::channel();
    let request = options(&format!(
        "printf started >&{}; cat <&{} >/dev/null",
        notice.fd(),
        go.fd()
    ));
    let run_root = root.clone();
    let run = std::thread::spawn(move || {
        let disk = FakeDisk {
            pauses: Some(Pauses {
                entered: entered_tx,
                proceed: proceed_rx,
            }),
            ..Default::default()
        };
        supervise(&request, &run_root, &disk)
    });
    let wait = |stage: &str| {
        assert_eq!(entered.recv_timeout(Duration::from_secs(8)).unwrap(), stage);
    };

    wait("attach");
    expect_live(&root, "attaching", true);
    proceed.send(()).unwrap();
    wait("create");
    expect_live(&root, "creating_volume", true);
    proceed.send(()).unwrap();
    wait("mount");
    expect_live(&root, "mounting", true);
    proceed.send(()).unwrap();

    // The callback announces itself, then waits for the test.
    notice.expect(b"started");
    // The supervisor records the running group only after spawn returns, so
    // the callback can announce itself while the record still says starting.
    let leaving_launch = Instant::now() + PROBE_LIMIT;
    while single(&status_elsewhere(&root).0)["stage"] == "callback_starting" {
        assert!(
            Instant::now() < leaving_launch,
            "the record stayed at callback_starting for {PROBE_LIMIT:?}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let status = expect_live(&root, "callback_running", false);
    let callback = &single(&status)["callback"];
    assert_eq!(callback["alive"], true, "{status:#}");
    assert!(callback["id"].as_u64().unwrap() > 1, "{status:#}");
    drop(go);

    wait("detach");
    expect_live(&root, "releasing", true);
    proceed.send(()).unwrap();

    assert_eq!(run.join().unwrap(), 0);
    let (status, code) = status_elsewhere(&root);
    assert_eq!(status["reservations"], serde_json::json!([]), "{status:#}");
    assert_eq!(blocked_codes(&status), Vec::<&str>::new());
    assert_eq!(code, 0);
}

#[test]
fn another_process_sees_a_reserved_and_a_mounted_run() {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("state");
    let deadline = Deadline::after(Duration::from_secs(2));
    let lock = store::lock(&root, deadline).unwrap();
    let (dir, _) = store::reserve(&root, &options("exit 0"), "boot-a".into()).unwrap();
    drop(lock);
    expect_live(&root, "reserved", false);
    store::forget(&dir).unwrap();

    let disk = FakeDisk::default();
    let mut ready = prepare(&options("exit 0"), &root, &disk, Deadline::after(PREPARE)).unwrap();
    expect_live(&root, "mounted", false);
    assert!(finish(&root, &mut ready, &disk, true));
    assert_eq!(status_elsewhere(&root).1, 0);
}

#[test]
fn another_process_sees_nothing_held_while_the_callback_runs_on_ssd() {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("state");
    let (mut notice, go) = (Handoff::from_callback(), Handoff::to_callback());
    let request = options(&format!(
        "test \"$DEVELOP_TEST_RAMDISK_MODE\" = ssd && printf ssd >&{} && cat <&{} >/dev/null",
        notice.fd(),
        go.fd()
    ));
    let run_root = root.clone();
    let run = std::thread::spawn(move || {
        let disk = FakeDisk {
            capacity_mib: Some(0),
            ..Default::default()
        };
        supervise(&request, &run_root, &disk)
    });
    notice.expect(b"ssd");
    let (status, code) = status_elsewhere(&root);
    assert_eq!(status["reservations"], serde_json::json!([]), "{status:#}");
    assert_eq!(code, 0);
    drop(go);
    assert_eq!(run.join().unwrap(), 0);
}

/// After its run is gone, a leftover first settles, then the next run
/// recovers it, and then status no longer lists it.
fn settles_then_disappears(root: &Path, dir: &Path, disk: &FakeDisk) {
    let (status, code) = status_elsewhere(root);
    let entry = single(&status);
    assert_eq!(entry["owner"]["alive"], false, "{status:#}");
    assert_eq!(entry["standing"], "settling", "{status:#}");
    assert_eq!(entry["next_run"], "recovers_after_settling", "{status:#}");
    assert!(entry["settles_at"].as_u64().is_some(), "{status:#}");
    assert_eq!(blocked_codes(&status), vec!["reservation_pending"]);
    assert_eq!(code, 3);

    age(dir, lifecycle::SETTLE + Duration::from_secs(1));
    let (status, code) = status_elsewhere(root);
    let entry = single(&status);
    assert_eq!(entry["standing"], "abandoned", "{status:#}");
    assert_eq!(entry["next_run"], "recovers", "{status:#}");
    assert_eq!(blocked_codes(&status), Vec::<&str>::new(), "{status:#}");
    assert_eq!(code, 3);

    assert_eq!(reap_count(root, disk), 0);
    let (status, code) = status_elsewhere(root);
    assert_eq!(status["reservations"], serde_json::json!([]), "{status:#}");
    assert_eq!(code, 0);
}

#[test]
fn abandoned_mounted_volume_is_counted_until_unused_can_be_confirmed() {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("state");
    let disk = FakeDisk {
        detach_fails: true,
        ..Default::default()
    };
    assert_ne!(supervise(&options("exit 0"), &root, &disk), 0);
    let dir = only_run(&root);
    orphan(&dir);
    age(&dir, lifecycle::SETTLE + Duration::from_secs(1));
    for disk in [
        disk,
        FakeDisk {
            absence_fails: true,
            ..Default::default()
        },
    ] {
        let report = super::super::status::collect(&root, &disk).unwrap();
        assert_eq!(report.exit_code(), 4);
        let value = serde_json::to_value(report).unwrap();
        assert_eq!(single(&value)["next_run"], "cannot_recover", "{value:#}");
        assert_eq!(value["held_reservations"], 1, "{value:#}");
    }
}

#[test]
fn a_detach_that_timed_out_is_reported_until_recovered() {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("state");
    let disk = FakeDisk {
        mutation_times_out: Some("detach"),
        ..Default::default()
    };
    assert_ne!(supervise(&options("exit 0"), &root, &disk), 0);
    let dir = only_run(&root);
    let (status, code) = status_elsewhere(&root);
    let entry = single(&status);
    assert_eq!(entry["stage"], "releasing", "{status:#}");
    assert_eq!(entry["standing"], "live", "the run's process still lives");
    assert_eq!(code, 0);

    orphan(&dir);
    settles_then_disappears(&root, &dir, &FakeDisk::default());
}

#[test]
fn a_run_killed_during_attach_is_reported_until_recovered() {
    const ROOT: &str = "RUN_TEST_RAMDISK_STATUS_CRASH_FIXTURE";
    if let Some(root) = std::env::var_os(ROOT) {
        let root = PathBuf::from(root);
        let disk = FakeDisk {
            attach_notice: Some(root.join("attaching")),
            ..Default::default()
        };
        let _ = prepare(&options("exit 0"), &root, &disk, Deadline::after(PREPARE));
        panic!("crash fixture must stop at attach");
    }
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("state");
    let mut worker = rerun_test(
        module_path!(),
        "a_run_killed_during_attach_is_reported_until_recovered",
    )
    .env(ROOT, &root)
    .spawn()
    .unwrap();
    assert!(wait_for_marker(&root.join("attaching")));
    let _ = worker.kill();
    worker.wait().unwrap();
    let dir = only_run(&root);
    assert_eq!(single(&status_elsewhere(&root).0)["stage"], "attaching");
    settles_then_disappears(&root, &dir, &FakeDisk::default());
}

#[test]
fn a_callback_stopped_by_job_control_leaves_nothing_behind() {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("state");
    let disk = FakeDisk::default();
    assert_eq!(
        supervise(&options("kill -TSTP $$"), &root, &disk),
        128 + libc::SIGTSTP
    );
    let (status, code) = status_elsewhere(&root);
    assert_eq!(status["reservations"], serde_json::json!([]), "{status:#}");
    assert_eq!(code, 0);
}

#[test]
fn unreadable_reservations_are_listed_and_need_a_person() {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("state");
    let deadline = Deadline::after(Duration::from_secs(2));
    let lock = store::lock(&root, deadline).unwrap();
    for record in [b"{".as_slice(), br#"{"version":99}"#.as_slice()] {
        let (dir, _) = store::reserve(&root, &options("exit 0"), "boot-a".into()).unwrap();
        std::fs::write(dir.join("reservation.json"), record).unwrap();
    }
    drop(lock);
    let (status, code) = status_elsewhere(&root);
    let entries = status["reservations"].as_array().unwrap();
    assert_eq!(entries.len(), 2, "{status:#}");
    for entry in entries {
        assert_eq!(entry["record"], "unreadable", "{status:#}");
        assert_eq!(entry["next_run"], "cannot_recover", "{status:#}");
        assert_eq!(
            entry["mib"],
            crate::test_ramdisk::MAX_SIZE_MIB,
            "{status:#}"
        );
    }
    assert!(
        entries
            .iter()
            .any(|entry| entry["detail"].as_str().unwrap().contains("version 99")),
        "{status:#}"
    );
    assert_eq!(code, 4);
}

#[test]
fn status_takes_no_lock_and_writes_nothing() {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("state");
    let (status, code) = status_elsewhere(&root);
    assert_eq!(status["reservations"], serde_json::json!([]));
    assert_eq!(code, 0);
    assert!(!root.exists(), "status must not create the root");

    let deadline = Deadline::after(Duration::from_secs(2));
    let _lock = store::lock(&root, deadline).unwrap();
    let (dir, _) = store::reserve(&root, &options("exit 0"), "boot-a".into()).unwrap();
    let snapshot = |root: &Path| {
        let mut files = Vec::new();
        for dir in [root.to_owned(), dir.clone()] {
            for entry in dir.read_dir().unwrap() {
                let entry = entry.unwrap();
                let meta = entry.metadata().unwrap();
                files.push((entry.path(), meta.len(), meta.modified().unwrap()));
            }
        }
        files.sort();
        files
    };
    let before = snapshot(&root);
    // The lock stays held by this process; status answers anyway.
    let started = Instant::now();
    assert_eq!(single(&status_elsewhere(&root).0)["stage"], "reserved");
    assert!(
        started.elapsed() < LOCK_WAIT_FOR_TEST,
        "status waited for the lock"
    );
    assert_eq!(snapshot(&root), before);
}

/// Well under the lock wait a run would take.
const LOCK_WAIT_FOR_TEST: Duration = Duration::from_secs(2);

#[test]
fn a_volume_left_in_use_after_the_callback_reads_as_releasing() {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("state");
    let disk = FakeDisk {
        detach_fails: true,
        ..Default::default()
    };
    assert_ne!(supervise(&options("exit 0"), &root, &disk), 0);
    let (status, _) = status_elsewhere(&root);
    let entry = single(&status);
    assert_eq!(entry["stage"], "releasing", "{status:#}");
    assert_eq!(entry["mutation_pending"], false, "{status:#}");
}

#[test]
fn status_observes_every_abandoned_device_in_one_observation() {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("state");
    drop(store::lock(&root, Deadline::after(Duration::from_secs(2))).unwrap());
    let mut raws = Vec::new();
    for (check, raw) in [("a", "disk95"), ("b", "disk96"), ("c", "disk97")] {
        let options = Options::for_test("test", check, 256, &[]);
        let (dir, mut state) = store::reserve(&root, &options, "boot-a".into()).unwrap();
        state
            .update(&dir, |state| {
                state.disk = if check == "a" {
                    store::Disk::Raw(raw.into())
                } else {
                    store::Disk::Volume(Volume {
                        raw: raw.into(),
                        ..test_volume()
                    })
                }
            })
            .unwrap();
        orphan(&dir);
        raws.push(raw.to_owned());
    }
    let disk = FakeDisk {
        raw_missing: true,
        ..Default::default()
    };
    let status = super::super::status::collect(&root, &disk).unwrap();
    assert!(
        status
            .reservations
            .iter()
            .all(|entry| entry.standing == "abandoned" && entry.disk == "gone"),
        "{status:#?}"
    );
    let mut checks = disk.absence_checks.take();
    assert_eq!(checks.len(), 1, "{checks:?}");
    checks[0].sort();
    assert_eq!(checks[0], raws);
}
