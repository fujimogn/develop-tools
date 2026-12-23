use super::lifecycle::{finish, prepare};
use super::*;
use crate::test_ramdisk::rerun_test;
use std::cell::RefCell;
use std::process::Command;
use std::time::Instant;

mod status;

#[derive(Default)]
struct FakeDisk {
    events: RefCell<Vec<&'static str>>,
    attach_fails: bool,
    create_fails: bool,
    foreign_raw: bool,
    attach_gate: Option<(std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>)>,
    live_image: bool,
    raw_missing: bool,
    absence_fails: bool,
    related_device_remains: bool,
    /// Memory free now, in MiB.
    capacity_mib: Option<u64>,
    physical_mib: Option<u64>,
    overrides: Overrides,
    detach_fails: bool,
    detach_probe_times_out: bool,
    mutation_times_out: Option<&'static str>,
    attach_notice: Option<PathBuf>,
    /// An APFS volume named after the run exists on the raw device.
    volume_named: bool,
    /// Stops inside each disk change to announce it, until told to go on.
    pauses: Option<Pauses>,
    /// The raw devices of each batched absence observation.
    absence_checks: RefCell<Vec<Vec<String>>>,
    /// When this host booted; the Unix epoch when unset.
    booted_at: Option<std::time::SystemTime>,
}

struct Pauses {
    entered: std::sync::mpsc::Sender<&'static str>,
    proceed: std::sync::mpsc::Receiver<()>,
}

impl DiskOps for FakeDisk {
    fn boot_id(&self, _: Deadline) -> Result<String, String> {
        Ok("boot-a".into())
    }

    fn booted_at(&self, _: Deadline) -> Result<std::time::SystemTime, String> {
        Ok(self.booted_at.unwrap_or(std::time::UNIX_EPOCH))
    }

    fn host(&self, _: Deadline) -> Result<Host, String> {
        let physical_mib = self.physical_mib.unwrap_or(64 * 1024);
        Ok(Host {
            physical_mib,
            available_mib: self.capacity_mib.unwrap_or(physical_mib),
        })
    }

    fn overrides(&self) -> Result<Overrides, String> {
        Ok(self.overrides)
    }

    fn attach(&self, _: u64, _: Deadline, mark: &mut Mutation<'_>) -> Result<String, String> {
        mark(true)?;
        self.pause("attach");
        self.events.borrow_mut().push("attach");
        if let Some(notice) = &self.attach_notice {
            std::fs::write(notice, b"attaching").unwrap();
            loop {
                std::thread::park();
            }
        }
        if let Some((entered, proceed)) = &self.attach_gate {
            entered.send(()).unwrap();
            proceed.recv_timeout(Duration::from_secs(8)).unwrap();
        }
        self.mutation("attach")?;
        mark(false)?;
        if self.attach_fails {
            Err("test attach failure".into())
        } else {
            Ok("disk99".into())
        }
    }

    fn create_volume(
        &self,
        raw: &str,
        name: &str,
        _: Deadline,
        mark: &mut Mutation<'_>,
    ) -> Result<Volume, String> {
        mark(true)?;
        self.pause("create");
        self.events.borrow_mut().push("create");
        mark(false)?;
        if self.create_fails {
            return Err("test volume creation failure".into());
        }
        Ok(Volume {
            raw: raw.into(),
            container: "disk98".into(),
            device: "disk98s1".into(),
            uuid: "test-uuid".into(),
            name: name.into(),
        })
    }

    fn mount(
        &self,
        _: &Volume,
        _: &Path,
        _: Deadline,
        mark: &mut Mutation<'_>,
    ) -> Result<(), String> {
        mark(true)?;
        self.events.borrow_mut().push("mount");
        self.pause("mount");
        self.mutation("mount")?;
        mark(false)
    }

    fn observe_unused_volume(&self, _: &Volume, _: &Path, _: Deadline) -> Result<(), String> {
        if self.detach_fails {
            return Err("test volume in use".into());
        }
        Ok(())
    }

    fn release_volume(
        &self,
        _: &Volume,
        mount: &Path,
        _: Deadline,
        mark: &mut Mutation<'_>,
    ) -> Result<bool, String> {
        if self.raw_missing || self.detached() {
            return Ok(!self.related_device_remains);
        }
        if self.detach_probe_times_out {
            process::disk_command(
                "/bin/sleep",
                &["2".as_ref()],
                process::Operation::Observe,
                Deadline::after(Duration::from_millis(40)),
            )?;
        }
        if self.detach_fails {
            return Err("test volume in use".into());
        }
        mark(true)?;
        self.events.borrow_mut().push("detach");
        self.pause("detach");
        self.mutation("detach")?;
        // A real unmount removes the volume's contents from view at this mount point.
        for name in ["scratch", "fixture-build-tree"] {
            let path = mount.join(name);
            if path.exists() {
                std::fs::remove_dir(path).unwrap();
            }
        }
        mark(false)?;
        Ok(true)
    }

    fn detach_raw(&self, raw: &str, _: Deadline, mark: &mut Mutation<'_>) -> Result<(), String> {
        assert_eq!(raw, "disk99");
        if self.raw_missing {
            return Ok(());
        }
        if self.foreign_raw {
            return Err("test raw device has related devices".into());
        }
        mark(true)?;
        self.events.borrow_mut().push("detach-raw");
        mark(false)
    }

    fn raw_absent(&self, _: &str, _: Deadline) -> Result<bool, String> {
        if self.absence_fails {
            return Err("test disk observation failed".into());
        }
        Ok(self.raw_missing || self.detached())
    }

    fn raws_absent(&self, raws: &[&str], deadline: Deadline) -> Result<Vec<bool>, String> {
        self.absence_checks
            .borrow_mut()
            .push(raws.iter().map(|raw| (*raw).to_owned()).collect());
        raws.iter()
            .map(|raw| self.raw_absent(raw, deadline))
            .collect()
    }

    fn no_unclaimed_ram_image(
        &self,
        live_raws: &HashSet<String>,
        _: Deadline,
    ) -> Result<bool, String> {
        Ok(!self.live_image || live_raws.contains("disk99"))
    }

    fn named_volume(&self, raw: &str, name: &str, _: Deadline) -> Result<Option<Volume>, String> {
        Ok(self.volume_named.then(|| Volume {
            raw: raw.into(),
            container: "disk98".into(),
            device: "disk98s1".into(),
            uuid: "test-uuid".into(),
            name: name.into(),
        }))
    }
}

impl FakeDisk {
    fn pause(&self, stage: &'static str) {
        if let Some(pauses) = &self.pauses {
            pauses.entered.send(stage).unwrap();
            pauses.proceed.recv_timeout(Duration::from_secs(8)).unwrap();
        }
    }

    /// The last volume this disk saw was detached.
    fn detached(&self) -> bool {
        self.events
            .borrow()
            .iter()
            .rev()
            .find(|event| matches!(**event, "mount" | "detach"))
            == Some(&"detach")
    }

    fn mutation(&self, stage: &str) -> Result<(), String> {
        if self.mutation_times_out == Some(stage) {
            process::disk_command(
                "/bin/sleep",
                &["4".as_ref()],
                process::Operation::Mutate,
                Deadline::after(Duration::from_millis(50)),
            )?;
        }
        Ok(())
    }
}

fn options(script: &str) -> Options {
    Options {
        size_mib: 1024,
        repository: "example".into(),
        check: "unit-tests".into(),
        fixtures: vec!["build-tree".into()],
        command: vec!["/bin/sh".into(), "-c".into(), script.into()],
    }
}

#[test]
fn passes_ready_and_fixture_separately_and_detaches_after_callback_failure() {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("state");
    let disk = FakeDisk::default();
    let options = options(concat!(
        "test \"$DEVELOP_TEST_RAMDISK_MODE\" = ram && ",
        "test -d \"$DEVELOP_TEST_RAMDISK_SCRATCH\" && ",
        "test -d \"$DEVELOP_TEST_RAMDISK_FIXTURE_BUILD_TREE\" && ",
        "test \"$DEVELOP_TEST_RAMDISK_SCRATCH\" != \"$DEVELOP_TEST_RAMDISK_FIXTURE_BUILD_TREE\" && ",
        "test \"${TMPDIR-}\" != \"$DEVELOP_TEST_RAMDISK_SCRATCH\" && exit 7",
    ));
    assert_eq!(supervise(&options, &root, &disk), 7);
    assert_eq!(
        *disk.events.borrow(),
        ["attach", "create", "mount", "detach"]
    );
    assert_eq!(
        root.read_dir().unwrap().count(),
        1,
        "only the common lock remains"
    );
}

#[test]
fn failed_attach_uses_ssd_only_when_absence_is_proven() {
    let parent = tempfile::tempdir().unwrap();
    let options = options(concat!(
        "test \"$DEVELOP_TEST_RAMDISK_MODE\" = ssd && ",
        "test -z \"${DEVELOP_TEST_RAMDISK_FIXTURE_BUILD_TREE-}\" && exit 17",
    ));
    let disk = FakeDisk {
        attach_fails: true,
        ..Default::default()
    };
    assert_eq!(supervise(&options, &parent.path().join("safe"), &disk), 17);
    let disk = FakeDisk {
        attach_fails: true,
        live_image: true,
        ..Default::default()
    };
    let uncertain = parent.path().join("uncertain");
    assert_eq!(supervise(&options, &uncertain, &disk), 1);
    assert_eq!(
        uncertain.read_dir().unwrap().count(),
        2,
        "the reservation remains"
    );
}

#[test]
fn failed_attach_uses_ssd_when_the_only_image_belongs_to_a_live_reservation() {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("state");
    let active_disk = FakeDisk::default();
    let active_options = options("exit 0");
    let mut active = prepare(
        &active_options,
        &root,
        &active_disk,
        Deadline::after(PREPARE),
    )
    .unwrap();
    let failed_attach = FakeDisk {
        attach_fails: true,
        live_image: true,
        ..Default::default()
    };
    let mut other = options("test \"$DEVELOP_TEST_RAMDISK_MODE\" = ssd && exit 17");
    other.repository = "other".into();
    let code = supervise(&other, &root, &failed_attach);
    let remaining = root.read_dir().unwrap().count();
    assert!(finish(&root, &mut active, &active_disk, true));
    assert_eq!(code, 17);
    assert_eq!(remaining, 2, "the live reservation and lock remain");
}

#[test]
fn timeout_before_detach_can_be_recovered_on_the_same_boot() {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("state");
    let disk = FakeDisk {
        detach_probe_times_out: true,
        ..Default::default()
    };
    let mut ready = prepare(&options("exit 0"), &root, &disk, Deadline::after(PREPARE)).unwrap();
    assert!(!finish(&root, &mut ready, &disk, true));
    let dir = ready.dir.clone();
    let path = dir.join("reservation.json");
    let mut snapshot: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let mut owner = Command::new("/bin/sh")
        .args(["-c", "exit 0"])
        .spawn()
        .unwrap();
    snapshot["owner"] = owner.id().into();
    owner.wait().unwrap();
    std::fs::write(&path, serde_json::to_vec(&snapshot).unwrap()).unwrap();
    let deadline = Deadline::after(Duration::from_secs(2));
    let _lock = store::lock(&root, deadline).unwrap();
    let recovery = FakeDisk::default();
    assert_eq!(
        lifecycle::recover(&root, "boot-a", &recovery, deadline)
            .unwrap()
            .count,
        0
    );
    assert_eq!(*recovery.events.borrow(), ["detach"]);
    assert!(!dir.exists());
}

#[test]
fn busy_after_success_reports_failure_and_preserves_state() {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("state");
    let disk = FakeDisk {
        detach_fails: true,
        ..Default::default()
    };
    assert_eq!(supervise(&options("exit 0"), &root, &disk), 1);
    assert_eq!(root.read_dir().unwrap().count(), 2);
}

#[test]
fn stopped_lock_holder_expires_without_creating_a_volume() {
    const ROOT: &str = "RUN_TEST_RAMDISK_LOCK_FIXTURE";
    if let Some(root) = std::env::var_os(ROOT) {
        let root = PathBuf::from(root);
        let _lock = store::lock(&root, Deadline::after(Duration::from_secs(1))).unwrap();
        std::fs::write(root.join("locked"), b"ready").unwrap();
        loop {
            std::thread::park();
        }
    }

    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("state");
    let mut owner = start_fixture(
        "stopped_lock_holder_expires_without_creating_a_volume",
        ROOT,
        &root,
    );
    if !wait_for_marker(&root.join("locked")) {
        let _ = owner.kill();
        let _ = owner.wait();
        panic!("fixture never acquired the lock");
    }
    let pid = owner.id() as i32;
    let stop_sent = unsafe { libc::kill(pid, libc::SIGSTOP) } == 0;
    let disk = FakeDisk::default();
    let deadline = Deadline::after(Duration::from_millis(50));
    let result = prepare(&options("exit 0"), &root, &disk, deadline);
    let _ = owner.kill();
    owner.wait().unwrap();
    assert!(stop_sent);
    assert!(matches!(
        result,
        Err(PrepareFailure::Unavailable(Reason::LockBusy, _))
    ));
    assert!(disk.events.borrow().is_empty());
}

#[test]
fn keeps_an_in_use_reservation_and_reaps_it_after_its_owner_has_exited() {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("state");
    let disk = FakeDisk {
        detach_fails: true,
        ..Default::default()
    };
    assert_eq!(supervise(&options("exit 0"), &root, &disk), 1);
    let run = root
        .read_dir()
        .unwrap()
        .filter_map(Result::ok)
        .find(|entry| entry.path().is_dir())
        .unwrap()
        .path();
    let path = run.join("reservation.json");
    let mut state: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let deadline = Deadline::after(Duration::from_secs(2));
    let mut owner = Command::new("/bin/sh")
        .args(["-c", "read -r input"])
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    state["owner"] = owner.id().into();
    state["owner_started_us"] = store::process_started_us(owner.id()).into();
    std::fs::write(&path, serde_json::to_vec(&state).unwrap()).unwrap();
    let _lock = store::lock(&root, deadline).unwrap();
    let recovery = FakeDisk::default();
    let inventory = lifecycle::recover(&root, "boot-a", &recovery, deadline).unwrap();
    assert_eq!(
        (
            inventory.mib,
            inventory.count,
            !inventory.pending.is_empty()
        ),
        (1024, 1, false)
    );
    assert!(recovery.events.borrow().is_empty());
    owner.stdin.take();
    owner.wait().unwrap();
    assert_eq!(
        lifecycle::recover(&root, "boot-a", &recovery, deadline)
            .unwrap()
            .count,
        0
    );
    assert_eq!(*recovery.events.borrow(), ["detach"]);
    assert!(!run.exists());
}

#[test]
fn four_live_reservations_block_another_and_a_new_boot_releases_them() {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("state");
    let disk = FakeDisk::default();
    let deadline = Deadline::after(Duration::from_secs(2));
    let lock = store::lock(&root, deadline).unwrap();
    for serial in 0..4 {
        let mut options = options("exit 0");
        options.check = format!("check-{serial}");
        options.size_mib = 6144;
        store::reserve(&root, &options, "boot-a".into()).unwrap();
    }
    drop(lock);
    let result = prepare(&options("exit 0"), &root, &disk, deadline);
    assert!(matches!(
        result,
        Err(PrepareFailure::Unavailable(Reason::ReservationLimit, _))
    ));
    assert!(disk.events.borrow().is_empty());
    let _lock = store::lock(&root, deadline).unwrap();
    assert_eq!(
        lifecycle::recover(&root, "boot-b", &disk, deadline)
            .unwrap()
            .count,
        0
    );
    assert!(disk.events.borrow().is_empty());
}

#[test]
fn missing_raw_device_with_an_unconfirmed_volume_keeps_the_reservation() {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("state");
    let disk = FakeDisk {
        raw_missing: true,
        related_device_remains: true,
        ..Default::default()
    };
    let mut ready = prepare(&options("exit 0"), &root, &disk, Deadline::after(PREPARE)).unwrap();
    let mount = ready.dir.join("mount");
    // The mount is no longer visible, but related devices have not been confirmed gone.
    std::fs::remove_dir(mount.join("scratch")).unwrap();
    std::fs::remove_dir(mount.join("fixture-build-tree")).unwrap();
    assert!(!finish(&root, &mut ready, &disk, true));
    assert!(ready.dir.join("reservation.json").is_file());
    assert!(!disk.events.borrow().contains(&"detach"));
}

#[test]
fn simultaneous_requests_respect_the_host_budget_and_keep_distinct_names() {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("state");
    let barrier = std::sync::Barrier::new(2);
    let results = std::thread::scope(|scope| {
        let handles = [("first", "unit"), ("second", "smoke")].map(|(repo, check)| {
            let (root, barrier) = (&root, &barrier);
            scope.spawn(move || {
                let disk = FakeDisk {
                    capacity_mib: Some(6144),
                    ..Default::default()
                };
                let mut options = options("exit 0");
                options.repository = repo.into();
                options.check = check.into();
                options.size_mib = 6144;
                barrier.wait();
                match prepare(&options, root, &disk, Deadline::after(PREPARE)) {
                    Ok(ready) => {
                        assert!(
                            ready
                                .state
                                .name
                                .starts_with(&format!("ramdisk-{repo}-{check}-"))
                        );
                        assert_eq!(*disk.events.borrow(), ["attach", "create", "mount"]);
                        Some((ready, disk))
                    }
                    Err(PrepareFailure::Unavailable(reason, _)) => {
                        assert_eq!(reason, Reason::MemoryPressure);
                        assert!(disk.events.borrow().is_empty());
                        None
                    }
                    Err(error) => panic!("{error:?}"),
                }
            })
        });
        handles.map(|handle| handle.join().unwrap())
    });
    let mut admitted = results.into_iter().flatten();
    let (mut first, disk) = admitted.next().expect("one request must fit");
    assert!(admitted.next().is_none());
    assert!(finish(&root, &mut first, &disk, true));
    let mut second_options = options("exit 0");
    second_options.repository = "after-release".into();
    second_options.check = "integration".into();
    second_options.size_mib = 6144;
    let disk = FakeDisk {
        capacity_mib: Some(6144),
        ..Default::default()
    };
    let mut second = prepare(&second_options, &root, &disk, Deadline::after(PREPARE)).unwrap();
    assert!(
        second
            .state
            .name
            .starts_with("ramdisk-after-release-integration-")
    );
    assert_ne!(first.state.name, second.state.name);
    assert!(finish(&root, &mut second, &disk, true));
}

#[test]
fn a_timed_out_mutation_holds_ram_until_it_settles_then_is_recovered() {
    let parent = tempfile::tempdir().unwrap();
    for stage in ["attach", "mount", "detach"] {
        let root = parent.path().join(stage);
        let disk = FakeDisk {
            mutation_times_out: Some(stage),
            ..Default::default()
        };
        let started = Instant::now();
        let request = options("test \"$DEVELOP_TEST_RAMDISK_MODE\" = ram");
        assert_eq!(supervise(&request, &root, &disk), 1);
        assert!(started.elapsed() < Duration::from_secs(3));
        assert_eq!(disk.events.borrow().last(), Some(&stage));
        let run = only_run(&root);
        // The supervisor exits after reporting the failure.
        orphan(&run);

        // Just after: the change may still be completing in an OS service.
        let next = FakeDisk::default();
        let request = options("test \"$DEVELOP_TEST_RAMDISK_MODE\" = ssd && exit 17");
        assert_eq!(supervise(&request, &root, &next), 17, "{stage}");
        assert!(next.events.borrow().is_empty(), "{stage}");
        assert!(run.exists(), "{stage}: released before it settled");

        // Once settled, the next run observes the disk again and recovers.
        age(&run, lifecycle::SETTLE + Duration::from_secs(1));
        let next = FakeDisk::default();
        let request = options("test \"$DEVELOP_TEST_RAMDISK_MODE\" = ram");
        assert_eq!(supervise(&request, &root, &next), 0, "{stage}");
        let recovered: &[&str] = if stage == "attach" { &[] } else { &["detach"] };
        assert_eq!(
            *next.events.borrow(),
            [recovered, &["attach", "create", "mount", "detach"]].concat(),
            "{stage}"
        );
        assert!(!run.exists(), "{stage}");
        assert_eq!(
            root.read_dir().unwrap().count(),
            1,
            "{stage}: only the lock remains"
        );
    }
}

#[test]
fn ram_scratch_reaches_only_the_selected_test_child() {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("state");
    let disk = FakeDisk::default();
    // Model a Nextest setup hook: the callback retains the host TMPDIR and
    // explicitly sets the selected child's TMPDIR after the build subprocesses.
    let request = options(
        r#"
        set -eu
        for program in cargo rustc sccache; do
            /bin/sh -c 'test "${TMPDIR-}" != "$DEVELOP_TEST_RAMDISK_SCRATCH"' "$program"
        done
        TMPDIR=$DEVELOP_TEST_RAMDISK_SCRATCH /bin/sh -c '
            test "$TMPDIR" = "$DEVELOP_TEST_RAMDISK_SCRATCH" &&
            test -d "$DEVELOP_TEST_RAMDISK_FIXTURE_BUILD_TREE" &&
            test "$TMPDIR" != "$DEVELOP_TEST_RAMDISK_FIXTURE_BUILD_TREE"'
        /bin/sh -c 'test "${TMPDIR-}" != "$DEVELOP_TEST_RAMDISK_SCRATCH"' other-test
    "#,
    );
    assert_eq!(supervise(&request, &root, &disk), 0);
    assert_eq!(
        *disk.events.borrow(),
        ["attach", "create", "mount", "detach"]
    );
}

#[test]
fn a_crashed_reservation_without_a_raw_id_counts_until_absence_is_proven() {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("state");
    let deadline = Deadline::after(Duration::from_secs(3));
    let lock = store::lock(&root, deadline).unwrap();
    let mut request = options("exit 0");
    request.size_mib = 6144;
    let (dir, mut state) = store::reserve(&root, &request, "boot-a".into()).unwrap();
    state
        .update(&dir, |state| state.disk = store::Disk::AttachAttempted)
        .unwrap();
    let path = dir.join("reservation.json");
    let mut snapshot: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let mut owner = Command::new("/bin/sh")
        .args(["-c", "exit 0"])
        .spawn()
        .unwrap();
    snapshot["owner"] = owner.id().into();
    owner.wait().unwrap();
    std::fs::write(&path, serde_json::to_vec(&snapshot).unwrap()).unwrap();
    drop(lock);

    let candidate = FakeDisk {
        live_image: true,
        capacity_mib: Some(6144),
        ..Default::default()
    };
    assert!(matches!(
        prepare(&request, &root, &candidate, deadline),
        Err(PrepareFailure::Unavailable(Reason::MemoryPressure, _))
    ));
    assert!(path.is_file());
    assert!(candidate.events.borrow().is_empty());

    let _lock = store::lock(&root, deadline).unwrap();
    let absent = FakeDisk::default();
    assert_eq!(
        lifecycle::recover(&root, "boot-a", &absent, deadline)
            .unwrap()
            .count,
        0
    );
    assert!(!path.exists());
    assert!(absent.events.borrow().is_empty());
}

#[test]
fn sigkill_during_attach_keeps_the_mutation_reserved_until_it_settles() {
    const ROOT: &str = "RUN_TEST_RAMDISK_CRASH_FIXTURE";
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
    let mut worker = start_fixture(
        "sigkill_during_attach_keeps_the_mutation_reserved_until_it_settles",
        ROOT,
        &root,
    );
    let reached_attach = wait_for_marker(&root.join("attaching"));
    let _ = worker.kill();
    let status = worker.wait().unwrap();
    use std::os::unix::process::ExitStatusExt;
    assert!(
        reached_attach,
        "worker never published the attachment intent"
    );
    assert_eq!(status.signal(), Some(libc::SIGKILL));

    let disk = FakeDisk::default();
    let request = options("test \"$DEVELOP_TEST_RAMDISK_MODE\" = ssd && exit 17");
    assert_eq!(supervise(&request, &root, &disk), 17);
    assert!(disk.events.borrow().is_empty());
    let deadline = Deadline::after(Duration::from_secs(1));
    let _lock = store::lock(&root, deadline).unwrap();
    let retained = lifecycle::recover(&root, "boot-a", &disk, deadline).unwrap();
    assert_eq!(
        (retained.count, retained.mib, !retained.pending.is_empty()),
        (1, 1024, true)
    );
    // Settled with no RAM image left unclaimed: the attach never completed.
    age(&only_run(&root), lifecycle::SETTLE + Duration::from_secs(1));
    assert_eq!(
        lifecycle::recover(&root, "boot-a", &disk, deadline)
            .unwrap()
            .count,
        0
    );
    assert!(disk.events.borrow().is_empty());
}

#[test]
fn timing_leaves_stderr_capacity_for_cleanup_failure_diagnostics() {
    use std::io::{Read, Write};
    use std::os::fd::AsRawFd;

    const ROOT: &str = "RUN_TEST_RAMDISK_LIMITED_STDERR_FIXTURE";
    if let Some(root) = std::env::var_os(ROOT) {
        let root = PathBuf::from(root);
        std::fs::write(root.with_extension("ready"), b"ready").unwrap();
        for _ in 0..48 {
            timed("fixture disk command", || ());
        }
        let disk = FakeDisk {
            detach_fails: true,
            ..Default::default()
        };
        let code = supervise(&options("exec /bin/sleep 0.25"), &root, &disk);
        std::process::exit(code);
    }

    let parent = tempfile::tempdir().unwrap();
    // The old switch "1" enabled stderr timing. It now names a regular file.
    for (case, destination) in [
        ("control", None),
        ("file", Some("1")),
        ("directory", Some(".")),
    ] {
        let root = parent.path().join(case);
        let (mut reader, mut writer) = std::io::pipe().unwrap();
        let fd = writer.as_raw_fd();
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
        assert!(flags >= 0);
        assert_eq!(
            unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) },
            0
        );
        let mut capacity = 0;
        loop {
            match writer.write(b"x") {
                Ok(1) => capacity += 1,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => break,
                result => panic!("could not measure pipe capacity: {result:?}"),
            }
        }
        let mut filler = vec![b'x'; capacity];
        reader.read_exact(&mut filler).unwrap();
        // Allow a cleanup diagnostic through while the parent leaves stderr unread.
        let filled = capacity.checked_sub(1024).expect("pipe smaller than 1 KiB");
        writer.write_all(&filler[..filled]).unwrap();
        assert_eq!(unsafe { libc::fcntl(fd, libc::F_SETFL, flags) }, 0);

        let mut command = rerun_test(
            module_path!(),
            "timing_leaves_stderr_capacity_for_cleanup_failure_diagnostics",
        );
        command
            .current_dir(parent.path())
            .env(ROOT, &root)
            .stderr(writer);
        if let Some(destination) = destination {
            command.env("DEVELOP_TEST_RAMDISK_TIMING", destination);
        } else {
            command.env_remove("DEVELOP_TEST_RAMDISK_TIMING");
        }
        let mut worker = command.spawn().unwrap();
        drop(command);
        let started = wait_for_marker(&root.with_extension("ready"));
        let deadline = Instant::now() + Duration::from_secs(3);
        let status = loop {
            if let Some(status) = worker.try_wait().unwrap() {
                break Some(status);
            }
            if !started || Instant::now() >= deadline {
                let _ = worker.kill();
                worker.wait().unwrap();
                break None;
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        let mut stderr = Vec::new();
        reader.read_to_end(&mut stderr).unwrap();
        let diagnostic = std::str::from_utf8(&stderr[filled..]).unwrap();
        assert!(started, "worker did not start");
        let status = status.unwrap_or_else(|| {
            panic!("cleanup failed to return for {case}; stderr: {diagnostic:?}")
        });
        assert_eq!(status.code(), Some(1), "{diagnostic}");
        assert!(diagnostic.contains("cleanup_deferred:"), "{diagnostic}");
        assert!(diagnostic.contains("test volume in use"), "{diagnostic}");
        assert!(!diagnostic.contains("timing:"), "{diagnostic}");
        if case == "file" {
            let log = std::fs::read_to_string(parent.path().join("1")).unwrap();
            assert!(log.contains(" stage=callback ms="), "{log}");
        }
    }
}

fn start_fixture(test: &str, variable: &str, root: &Path) -> std::process::Child {
    rerun_test(module_path!(), test)
        .env(variable, root)
        .spawn()
        .unwrap()
}

fn wait_for_marker(path: &Path) -> bool {
    let deadline = Instant::now() + Duration::from_secs(3);
    while !path.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    path.exists()
}

#[test]
fn successful_callback_can_finish_during_another_runs_preparation() {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("state");
    let started = parent.path().join("callback-started");
    let complete = parent.path().join("callback-complete");
    let (attaching, entered) = std::sync::mpsc::channel();
    let (release, proceed) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
        let (state, callback_started, callback_complete) = (&root, &started, &complete);
        let checking = scope.spawn(move || {
            let mut request = options(
                r#"
                touch "$1"
                left=500
                until test -f "$2"; do
                    left=$((left - 1))
                    test "$left" -gt 0 || exit 1
                    /bin/sleep 0.01
                done
            "#,
            );
            request.command.extend([
                "callback".into(),
                callback_started.as_os_str().into(),
                callback_complete.as_os_str().into(),
            ]);
            supervise(&request, state, &FakeDisk::default())
        });
        assert!(wait_for_marker(&started));
        let state = &root;
        let preparing = scope.spawn(move || {
            let disk = FakeDisk {
                attach_gate: Some((attaching, proceed)),
                ..Default::default()
            };
            let mut request = options("exit 0");
            request.repository = "other".into();
            supervise(&request, state, &disk)
        });
        entered.recv_timeout(Duration::from_secs(3)).unwrap();
        std::fs::write(&complete, b"done").unwrap();
        // The other run holds the actual common lock through its fake attach.
        std::thread::sleep(Duration::from_millis(2800));
        release.send(()).unwrap();
        assert_eq!(checking.join().unwrap(), 0);
        assert_eq!(preparing.join().unwrap(), 0);
    });
    assert_eq!(
        root.read_dir().unwrap().count(),
        1,
        "only the shared lock remains"
    );
}

#[test]
fn partially_prepared_bare_image_is_removed_before_ssd_fallback() {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("state");
    let disk = FakeDisk {
        create_fails: true,
        ..Default::default()
    };
    let request = options("test \"$DEVELOP_TEST_RAMDISK_MODE\" = ssd && exit 17");
    assert_eq!(supervise(&request, &root, &disk), 17);
    assert_eq!(*disk.events.borrow(), ["attach", "create", "detach-raw"]);
    assert_eq!(root.read_dir().unwrap().count(), 1);
}

#[test]
fn missing_reservation_with_an_empty_mount_directory_does_not_block_reaping() {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("state");
    let deadline = Deadline::after(Duration::from_secs(2));
    let _lock = store::lock(&root, deadline).unwrap();
    let (dir, _) = store::reserve(&root, &options("exit 0"), "boot-a".into()).unwrap();
    std::fs::create_dir(dir.join("mount")).unwrap();
    std::fs::remove_file(dir.join("reservation.json")).unwrap();

    let disk = FakeDisk::default();
    assert_eq!(
        lifecycle::recover(&root, "boot-a", &disk, deadline)
            .unwrap()
            .count,
        0
    );
    assert!(!dir.exists());
    assert!(disk.events.borrow().is_empty());
}

#[test]
fn partially_prepared_image_with_unknown_ownership_keeps_its_reservation() {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("state");
    let disk = FakeDisk {
        create_fails: true,
        foreign_raw: true,
        ..Default::default()
    };
    assert_eq!(supervise(&options("exit 17"), &root, &disk), 1);
    assert_eq!(*disk.events.borrow(), ["attach", "create"]);
    assert_eq!(root.read_dir().unwrap().count(), 2);
}

#[test]
fn missing_reservation_with_an_unclaimed_image_is_kept_while_the_others_are_recovered() {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("state");
    let deadline = Deadline::after(Duration::from_secs(2));
    let lock = store::lock(&root, deadline).unwrap();
    let (dir, _) = store::reserve(&root, &options("exit 0"), "boot-a".into()).unwrap();
    std::fs::create_dir(dir.join("mount")).unwrap();
    std::fs::remove_file(dir.join("reservation.json")).unwrap();
    drop(lock);
    let dead = abandoned_with(&root, |_| ());
    let disk = FakeDisk {
        live_image: true,
        ..Default::default()
    };

    let lock = store::lock(&root, deadline).unwrap();
    let inventory = lifecycle::recover(&root, "boot-a", &disk, deadline).unwrap();
    drop(lock);
    assert!(!dead.exists(), "recovery continued past the unrecorded run");
    assert!(dir.join("mount").is_dir(), "the unrecorded run is kept");
    assert_eq!(inventory.count, 1);
    assert!(disk.events.borrow().is_empty());

    // The image may be the unrecorded run's: new runs stay on SSD, as
    // status says, until it is gone.
    let Err(PrepareFailure::Unavailable(reason, detail)) =
        prepare(&options("exit 0"), &root, &disk, deadline)
    else {
        panic!("an unclaimed RAM image must keep new runs on SSD");
    };
    assert_eq!(reason, Reason::PrepareFailed);
    assert!(detail.contains(&dir.display().to_string()), "{detail}");
    let status = super::status::collect(&root, &disk).unwrap();
    assert_eq!(status.exit_code(), super::status::STUCK);
    let status = serde_json::to_value(&status).unwrap();
    assert_eq!(status["reservations"][0]["next_run"], "cannot_recover");
    assert_eq!(
        status["blocked_by"][0]["code"], "prepare_failed",
        "{status:#}"
    );
    assert!(disk.events.borrow().is_empty());

    // Once no unclaimed image exists, the next run forgets it.
    let absent = FakeDisk::default();
    let status = serde_json::to_value(super::status::collect(&root, &absent).unwrap()).unwrap();
    assert_eq!(
        status["reservations"][0]["next_run"], "recovers",
        "{status:#}"
    );
    assert_eq!(status["blocked_by"], serde_json::json!([]), "{status:#}");
    assert_eq!(reap_count(&root, &absent), 0);
    assert!(!dir.exists());
}

#[test]
fn an_abandoned_reservations_old_pending_mark_does_not_block_new_runs() {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("state");
    // Its owner died mid-change long ago; the raw device it left cannot be
    // bound to it, so it stays held for a person.
    let dir = abandoned_with(&root, |state| {
        state.disk = store::Disk::Raw("disk99".into());
        state.mutation_pending = true;
    });
    age(&dir, lifecycle::SETTLE + Duration::from_secs(1));
    let disk = FakeDisk::default();
    let status = super::status::collect(&root, &disk).unwrap();
    let json = serde_json::to_value(&status).unwrap();
    assert_eq!(
        json["reservations"][0]["next_run"], "cannot_recover",
        "{json:#}"
    );
    assert_eq!(json["blocked_by"], serde_json::json!([]), "{json:#}");

    let deadline = Deadline::after(Duration::from_secs(2));
    let _lock = store::lock(&root, deadline).unwrap();
    let inventory = lifecycle::recover(&root, "boot-a", &disk, deadline).unwrap();
    assert_eq!(inventory.count, 1);
    assert!(inventory.pending.is_empty());
}

/// Rewrite the record so that its owner is a process that has exited.
fn orphan(dir: &Path) {
    let path = dir.join("reservation.json");
    let mut snapshot: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let mut owner = Command::new("/bin/sh")
        .args(["-c", "exit 0"])
        .spawn()
        .unwrap();
    snapshot["owner"] = owner.id().into();
    owner.wait().unwrap();
    std::fs::write(&path, serde_json::to_vec(&snapshot).unwrap()).unwrap();
}

#[test]
fn an_unreadable_reservation_counts_at_the_largest_size_without_stopping_recovery() {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("state");
    let deadline = Deadline::after(Duration::from_secs(2));
    let _lock = store::lock(&root, deadline).unwrap();
    let (newer, _) = store::reserve(&root, &options("exit 0"), "boot-a".into()).unwrap();
    std::fs::write(newer.join("reservation.json"), br#"{"version":99}"#).unwrap();
    let mut request = options("exit 0");
    request.check = "dead".into();
    let (dead, _) = store::reserve(&root, &request, "boot-a".into()).unwrap();
    orphan(&dead);

    let disk = FakeDisk::default();
    let inventory = lifecycle::recover(&root, "boot-a", &disk, deadline).unwrap();
    assert_eq!(
        (inventory.count, inventory.mib),
        (1, crate::test_ramdisk::MAX_SIZE_MIB)
    );
    assert!(
        !dead.exists(),
        "recovery continued past the unreadable record"
    );
    assert!(
        newer.join("reservation.json").is_file(),
        "an unreadable record is never removed"
    );
    assert!(disk.events.borrow().is_empty());
}

/// The only run directory under `root`.
fn only_run(root: &Path) -> PathBuf {
    let mut runs = root
        .read_dir()
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.is_dir());
    let run = runs.next().expect("a run directory");
    assert!(runs.next().is_none(), "more than one run directory");
    run
}

/// Make the record look `by` older, as if no one had written it since.
fn age(dir: &Path, by: Duration) {
    let path = std::ffi::CString::new(
        dir.join("reservation.json")
            .into_os_string()
            .into_encoded_bytes(),
    )
    .unwrap();
    let then = std::time::SystemTime::now() - by;
    let seconds = then
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as libc::time_t;
    let times = [libc::timeval {
        tv_sec: seconds,
        tv_usec: 0,
    }; 2];
    assert_eq!(unsafe { libc::utimes(path.as_ptr(), times.as_ptr()) }, 0);
}

/// Record `callback` on a reservation of a run whose supervisor has died.
fn abandoned_with(root: &Path, change: impl FnOnce(&mut store::Reservation)) -> PathBuf {
    let deadline = Deadline::after(Duration::from_secs(2));
    let _lock = store::lock(root, deadline).unwrap();
    let (dir, mut state) = store::reserve(root, &options("exit 0"), "boot-a".into()).unwrap();
    std::fs::create_dir(dir.join("mount")).unwrap();
    state.update(&dir, change).unwrap();
    orphan(&dir);
    dir
}

fn reap_count(root: &Path, disk: &FakeDisk) -> usize {
    let deadline = Deadline::after(Duration::from_secs(2));
    let _lock = store::lock(root, deadline).unwrap();
    lifecycle::recover(root, "boot-a", disk, deadline)
        .unwrap()
        .count
}

fn test_volume() -> Volume {
    Volume {
        raw: "disk99".into(),
        container: "disk98".into(),
        device: "disk98s1".into(),
        uuid: "test-uuid".into(),
        name: String::new(),
    }
}

#[test]
fn a_launch_cut_short_by_the_supervisors_death_settles_then_is_recovered() {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("state");
    let dir = abandoned_with(&root, |state| {
        state.disk = store::Disk::Volume(Volume {
            name: state.name.clone(),
            ..test_volume()
        });
        state.callback = store::Callback::Launching;
    });
    let disk = FakeDisk::default();
    assert_eq!(
        reap_count(&root, &disk),
        1,
        "the callback may still be starting"
    );
    assert!(disk.events.borrow().is_empty());
    age(&dir, lifecycle::SETTLE + Duration::from_secs(1));
    assert_eq!(reap_count(&root, &disk), 0);
    assert_eq!(*disk.events.borrow(), ["detach"]);
    assert!(!dir.exists());
}

#[test]
fn a_launched_callback_that_outlived_its_supervisor_keeps_the_volume() {
    use std::os::unix::process::CommandExt;
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("state");
    let dir = abandoned_with(&root, |state| {
        state.disk = store::Disk::Volume(Volume {
            name: state.name.clone(),
            ..test_volume()
        });
        state.callback = store::Callback::Launching;
    });
    // The callback announced its group before exec; the supervisor died
    // before recording it.
    let mut command = Command::new("/bin/sleep");
    command.arg("30").process_group(0);
    process::announce_group(&mut command, store::launch_file(&dir).unwrap());
    let mut callback = command.spawn().unwrap();
    age(&dir, lifecycle::SETTLE + Duration::from_secs(1));
    let disk = FakeDisk::default();
    let kept = reap_count(&root, &disk);
    let announced = store::launched_group(&dir).unwrap();
    callback.kill().unwrap();
    callback.wait().unwrap();
    assert_eq!(announced, Some(callback.id()));
    assert_eq!(kept, 1, "the volume was taken from a running callback");
    assert!(disk.events.borrow().is_empty());
    assert_eq!(
        reap_count(&root, &disk),
        0,
        "released once the callback is gone"
    );
    assert_eq!(*disk.events.borrow(), ["detach"]);
}

#[test]
fn the_callback_announces_its_group_before_it_runs() {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("state");
    let request = options(
        r#"test "$(cat "$DEVELOP_TEST_RAMDISK_SCRATCH/../../callback.group")" = "$(ps -o pgid= -p $$ | tr -d ' ')""#,
    );
    assert_eq!(supervise(&request, &root, &FakeDisk::default()), 0);
}

#[test]
fn an_abandoned_raw_device_is_recovered_through_the_runs_unique_volume_name() {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("state");
    let dir = abandoned_with(&root, |state| {
        state.disk = store::Disk::Raw("disk99".into());
        state.mutation_pending = true;
    });
    age(&dir, lifecycle::SETTLE + Duration::from_secs(1));
    let unnamed = FakeDisk::default();
    assert_eq!(
        reap_count(&root, &unnamed),
        1,
        "a bare device cannot be bound to the run"
    );
    assert!(unnamed.events.borrow().is_empty());
    let named = FakeDisk {
        volume_named: true,
        ..Default::default()
    };
    assert_eq!(reap_count(&root, &named), 0);
    assert_eq!(*named.events.borrow(), ["detach"]);
    assert!(!dir.exists());
}

#[test]
fn a_pending_disk_change_is_named_as_the_reason_for_ssd() {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("state");
    let deadline = Deadline::after(Duration::from_secs(2));
    let lock = store::lock(&root, deadline).unwrap();
    let (dir, mut state) = store::reserve(&root, &options("exit 0"), "boot-a".into()).unwrap();
    state
        .update(&dir, |state| {
            state.disk = store::Disk::AttachAttempted;
            state.mutation_pending = true;
        })
        .unwrap();
    drop(lock);
    let disk = FakeDisk::default();
    let Err(PrepareFailure::Unavailable(reason, detail)) =
        prepare(&options("exit 0"), &root, &disk, deadline)
    else {
        panic!("a pending disk change must keep new runs on SSD");
    };
    assert_eq!(reason, Reason::ReservationPending);
    assert!(detail.contains(&dir.display().to_string()), "{detail}");
    assert!(detail.contains("run-test-ramdisk status"), "{detail}");
}

fn host(physical_mib: u64) -> Host {
    Host {
        physical_mib,
        available_mib: physical_mib,
    }
}

#[test]
fn the_budget_follows_each_hosts_memory_unless_the_machine_overrides_it() {
    let defaults = Overrides::default();
    for (physical, mib) in [
        (8 * 1024, 3 * 1024),
        (16 * 1024, 6 * 1024),
        (128 * 1024, 48 * 1024),
    ] {
        assert_eq!(
            Budget::of(host(physical), defaults),
            Budget { mib, volumes: 4 }
        );
    }
    let tuned = Overrides {
        mib: Some(2048),
        volumes: Some(6),
    };
    assert_eq!(
        Budget::of(host(128 * 1024), tuned),
        Budget {
            mib: 2048,
            volumes: 6
        }
    );
}

#[test]
fn a_large_host_with_more_volumes_admits_beyond_the_old_fixed_cap() {
    // Five 6 GiB volumes on a 128 GiB host: 30 GiB, past the former fixed
    // 24 GiB cap but inside 3/8 of its memory.
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("state");
    let disk = FakeDisk {
        physical_mib: Some(128 * 1024),
        overrides: Overrides {
            mib: None,
            volumes: Some(6),
        },
        ..Default::default()
    };
    let mut request = options("exit 0");
    request.size_mib = crate::test_ramdisk::MAX_SIZE_MIB;
    let held: Vec<_> = (0..5)
        .map(|_| prepare(&request, &root, &disk, Deadline::after(PREPARE)).unwrap())
        .collect();
    assert_eq!(held.len(), 5);
}

#[test]
fn a_small_host_refuses_what_its_memory_cannot_hold() {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("state");
    let disk = FakeDisk {
        physical_mib: Some(8 * 1024),
        ..Default::default()
    };
    let mut request = options("exit 0");
    request.size_mib = 2048;
    let _first = prepare(&request, &root, &disk, Deadline::after(PREPARE)).unwrap();
    let Err(PrepareFailure::Unavailable(reason, detail)) =
        prepare(&request, &root, &disk, Deadline::after(PREPARE))
    else {
        panic!("an 8 GiB host holds at most 3 GiB of RAM volumes");
    };
    assert_eq!(reason, Reason::CapacityExceeded);
    assert!(detail.contains("3072 MiB budget"), "{detail}");
}

#[test]
fn an_owner_pid_reused_by_another_process_is_not_the_owner() {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("state");
    let deadline = Deadline::after(Duration::from_secs(2));
    let lock = store::lock(&root, deadline).unwrap();
    let (dir, _) = store::reserve(&root, &options("exit 0"), "boot-a".into()).unwrap();
    drop(lock);
    let disk = FakeDisk::default();
    // This test's own process owns it, started when the record says.
    assert_eq!(reap_count(&root, &disk), 1);

    // The same PID, but a process that started at another time.
    let path = dir.join("reservation.json");
    let mut record: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let started = record["owner_started_us"].as_u64();
    assert_eq!(started.is_some(), cfg!(target_os = "macos"), "{record}");
    record["owner_started_us"] = (started.unwrap_or(1) + 1).into();
    std::fs::write(&path, serde_json::to_vec(&record).unwrap()).unwrap();
    let reused = if cfg!(target_os = "macos") { 0 } else { 1 };
    assert_eq!(reap_count(&root, &disk), reused);
    assert_eq!(dir.exists(), reused == 1);
}

#[test]
fn an_owner_is_alive_only_when_its_start_matches_where_both_are_known() {
    use lifecycle::same_owner;
    assert!(same_owner(Some(7), Some(7)));
    assert!(!same_owner(Some(7), Some(8)));
    // A record without a start, or a start that cannot be read: the PID alone.
    assert!(same_owner(None, Some(8)));
    assert!(same_owner(Some(7), None));
}

#[test]
fn an_unreadable_record_written_before_the_last_restart_is_forgotten() {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("state");
    let deadline = Deadline::after(Duration::from_secs(2));
    let lock = store::lock(&root, deadline).unwrap();
    let mut unreadable = Vec::new();
    for check in ["before", "after"] {
        let mut request = options("exit 0");
        request.check = check.into();
        let (dir, _) = store::reserve(&root, &request, "boot-a".into()).unwrap();
        std::fs::write(dir.join("reservation.json"), br#"{"version":99}"#).unwrap();
        unreadable.push(dir);
    }
    drop(lock);
    let [before, after] = <[PathBuf; 2]>::try_from(unreadable).unwrap();
    age(&before, Duration::from_secs(3600));
    let disk = FakeDisk {
        booted_at: Some(std::time::SystemTime::now() - Duration::from_secs(60)),
        ..Default::default()
    };

    let status = super::status::collect(&root, &disk).unwrap();
    let json = serde_json::to_value(&status).unwrap();
    let entry = |dir: &Path| {
        json["reservations"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["path"] == dir.to_str().unwrap())
            .cloned()
            .unwrap()
    };
    assert_eq!(entry(&before)["next_run"], "recovers", "{json:#}");
    assert_eq!(entry(&before)["standing"], "other_boot", "{json:#}");
    assert_eq!(entry(&after)["next_run"], "cannot_recover", "{json:#}");
    assert_eq!(json["held_reservations"], 1, "{json:#}");

    let lock = store::lock(&root, deadline).unwrap();
    let inventory = lifecycle::recover(&root, "boot-a", &disk, deadline).unwrap();
    drop(lock);
    assert_eq!(
        (inventory.count, inventory.mib),
        (1, crate::test_ramdisk::MAX_SIZE_MIB)
    );
    assert!(!before.exists(), "no RAM volume survives a restart");
    assert!(after.join("reservation.json").is_file());
    assert!(disk.events.borrow().is_empty());
}
