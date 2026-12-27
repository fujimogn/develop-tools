#[allow(dead_code)]
mod support;

use develop_tools_core::heavy_check::supervisor;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};

fn cli(ci: bool) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_run-heavy-check"));
    command
        .process_group(0)
        .env("GITHUB_ACTIONS", if ci { "true" } else { "false" });
    for key in [
        "DEVELOP_HEAVY_CHECK_SLOT_FD",
        "DEVELOP_HEAVY_CHECK_CONTROL_FD",
        "DEVELOP_HEAVY_CHECK_EVENT_FD",
    ] {
        command.env_remove(key);
    }
    command.stdin(Stdio::null());
    command
}

#[test]
fn payload_start_error_is_distinct_from_slot_failure() {
    let home = support::fixture();
    let missing = home.path().join("missing-command");
    for mut command in [cli(true), fixture_cli(home.path(), false)] {
        let output = command.arg("--").arg(&missing).output().unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(127), "{stderr}");
        assert!(stderr.contains("payload_start_failed"), "{stderr}");
        assert!(stderr.contains("os error"), "{stderr}");
        assert!(!stderr.contains("lock unavailable"), "{stderr}");
    }
}

#[test]
fn local_75_maps_to_one_but_ci_preserves_75() {
    let home = support::fixture();
    for (ci, expected) in [(false, 1), (true, 75)] {
        // Local admission must never acquire the real account's outer verify slot.
        // The fixture runs the same core; CI still exercises the released CLI entry point.
        let mut command = if ci {
            cli(true)
        } else {
            fixture_cli(home.path(), false)
        };
        let output = supervisor::spawn(command.args(["--", "/bin/sh", "-c", "exit 75"]))
            .unwrap()
            .wait_with_output()
            .unwrap();
        assert_eq!(output.status.code(), Some(expected));
    }
    for (cargo_jobs, nextest_threads, workers, expected) in [
        (None, None, None, "unset:unset:unset"),
        (Some("3"), Some("5"), Some("7"), "3:5:7"),
    ] {
        assert_child_parallelism(cli(true), cargo_jobs, nextest_threads, workers, expected);
    }
}

#[test]
fn child_parallelism_defaults_to_eight_and_preserves_explicit_values() {
    let home = support::fixture();
    for (cargo_jobs, nextest_threads, workers, expected) in [
        (None, None, None, "8:8:8"),
        (Some("3"), None, None, "3:8:8"),
        (None, Some("5"), None, "8:5:8"),
        (Some("3"), Some("5"), Some("7"), "3:5:7"),
    ] {
        assert_child_parallelism(
            fixture_cli(home.path(), false),
            cargo_jobs,
            nextest_threads,
            workers,
            expected,
        );
    }
}

#[test]
fn invalid_ramdisk_budget_does_not_block_an_ordinary_check() {
    let home = support::fixture();
    let config = home.path().join(".config/develop-tools");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join("heavy-check-slot.json"),
        r#"{"slots":1,"cargoBuildJobs":4,"nextestTestThreads":6,"testRamdiskMib":"invalid","testRamdiskVolumes":0}"#,
    ).unwrap();
    assert_child_parallelism(fixture_cli(home.path(), false), None, None, None, "4:6:6");
}

#[test]
fn account_parallelism_settings_are_overridden_independently() {
    let home = support::fixture();
    let config = home.path().join(".config/develop-tools");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join("heavy-check-slot.json"),
        r#"{"slots":1,"cargoBuildJobs":4,"nextestTestThreads":6}"#,
    )
    .unwrap();
    for (cargo_jobs, nextest_threads, workers, expected) in [
        (None, None, None, "4:6:6"),
        (Some("2"), None, None, "2:6:6"),
        (None, Some("3"), None, "4:3:6"),
        (None, None, Some("7"), "4:6:7"),
    ] {
        assert_child_parallelism(
            fixture_cli(home.path(), false),
            cargo_jobs,
            nextest_threads,
            workers,
            expected,
        );
    }
}

fn assert_child_parallelism(
    mut command: Command,
    cargo_jobs: Option<&str>,
    nextest_threads: Option<&str>,
    workers: Option<&str>,
    expected: &str,
) {
    for (key, value) in [
        ("CARGO_BUILD_JOBS", cargo_jobs),
        ("NEXTEST_TEST_THREADS", nextest_threads),
        ("DEVELOP_TEST_WORKERS", workers),
    ] {
        if let Some(value) = value {
            command.env(key, value);
        } else {
            command.env_remove(key);
        }
    }
    let output = command
        .args([
            "--",
            "/bin/sh",
            "-c",
            r#"printf '%s:%s:%s' "${CARGO_BUILD_JOBS-unset}" "${NEXTEST_TEST_THREADS-unset}" "${DEVELOP_TEST_WORKERS-unset}""#,
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8(output.stdout).unwrap(), expected);
}

use develop_tools_core::heavy_check::state::{self, NativeFilesystem, StateLayout};
use std::io::{BufRead, BufReader, Read};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::time::Duration;

fn fixture_cli(home: &std::path::Path, step: bool) -> Command {
    let mut c = support::harness_command();
    c.arg("--cli-fixture")
        .arg(home)
        .arg(if step { "step" } else { "real" })
        .env("GITHUB_ACTIONS", "false")
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    c
}
fn events(command: &mut Command) -> UnixStream {
    let (read, write) = UnixStream::pair().unwrap();
    let fd = write.as_raw_fd();
    // Move the owned writer into the pre-exec closure so it stays live through spawn.
    command.env("DEVELOP_HEAVY_CHECK_EVENT_FD", fd.to_string());
    unsafe {
        command.pre_exec(move || {
            assert_eq!(write.as_raw_fd(), fd);
            if libc::fcntl(fd, libc::F_SETFD, 0) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    read
}
fn read_events(mut read: UnixStream) -> Vec<serde_json::Value> {
    read.set_nonblocking(true).unwrap();
    let mut text = String::new();
    let _ = read.read_to_string(&mut text);
    text.lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect()
}

fn configure_admission(home: &std::path::Path, slots: u8) {
    let config = home.join(".config/develop-tools");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join("heavy-check-slot.json"),
        serde_json::json!({"slots": slots}).to_string(),
    )
    .unwrap();
}

#[test]
fn an_unreadable_config_falls_back_to_one_slot() {
    use std::os::unix::fs::PermissionsExt as _;

    // Root can read a mode-000 file, so this fixture needs an unprivileged account.
    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    let home = support::fixture();
    configure_admission(home.path(), 2);
    let config = home
        .path()
        .join(".config/develop-tools/heavy-check-slot.json");
    std::fs::set_permissions(config, std::fs::Permissions::from_mode(0o000)).unwrap();
    let output = fixture_cli(home.path(), false)
        .args(["--", "/bin/echo", "payload"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"payload\n");
    assert!(
        !home
            .path()
            .join(".cache/develop-tools/heavy-check/slot-2.lock")
            .exists()
    );
}

#[test]
fn invalid_slot_values_stop_before_the_payload() {
    let home = support::fixture();
    configure_admission(home.path(), 0);
    let output = fixture_cli(home.path(), false)
        .args(["--", "/bin/echo", "unexpected payload"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(75));
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("tests not run"));
}

#[test]
fn config_symlink_is_unavailable_instead_of_legacy_admission() {
    let home = support::fixture();
    let config = home.path().join(".config/develop-tools");
    std::fs::create_dir_all(&config).unwrap();
    std::os::unix::fs::symlink("missing.json", config.join("heavy-check-slot.json")).unwrap();
    let mut command = fixture_cli(home.path(), false);
    let output = supervisor::spawn(command.args(["--", "/bin/echo", "unexpected payload"]))
        .unwrap()
        .wait_with_output()
        .unwrap();
    assert_eq!(output.status.code(), Some(75));
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("tests not run"));
}

#[test]
fn status_observes_a_full_slot_without_registering_a_ticket() {
    use develop_tools_core::heavy_check::queue::Ticket;
    use std::io::Write as _;
    use std::os::unix::fs::OpenOptionsExt as _;

    let home = support::fixture();
    let source = support::Source {
        account: home.path().to_owned(),
        home: None,
    };
    let first = state::prepare(&source, &StateLayout::default(), &NativeFilesystem).unwrap();
    let data = first.path().to_owned();
    let _slot = Ticket::register(first)
        .unwrap()
        .try_acquire()
        .unwrap()
        .unwrap();
    let second = state::prepare(&source, &StateLayout::default(), &NativeFilesystem).unwrap();
    let mut waiter = Ticket::register(second).unwrap();
    assert!(waiter.try_acquire().unwrap().is_none());
    let next = data.join("queue/next");
    let sequence = std::fs::read(&next).unwrap();
    let pid = std::process::id();
    let acquired = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap();
    let stale = serde_json::json!({
        "event": "acquired",
        "runId": format!("{pid:x}-1"),
        "timestampEpochMs": 1,
        "repo": "old-repo",
        "command": "cargo check",
    });
    let current = serde_json::json!({
        "event": "acquired",
        "runId": format!("{pid:x}-{:x}", acquired.as_nanos()),
        "timestampEpochMs": acquired.as_millis(),
        "repo": "test-repo",
        "command": "cargo test",
    });
    let log = format!("{stale}\n{current}\n");
    let mut logfile = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(data.join("wait.jsonl"))
        .unwrap();
    write!(logfile, "{log}").unwrap();
    drop(logfile);

    let mut child =
        supervisor::spawn(fixture_cli(home.path(), false).args(["status", "--json"])).unwrap();
    if wait_for_child(&mut child).is_none() {
        unsafe { libc::kill(child.id() as i32, libc::SIGTERM) };
        let _ = child.wait();
        panic!("status waited for the held slot");
    }
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    let snapshot: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(snapshot["slots"], 1);
    assert_eq!(snapshot["waiting"], 1);
    assert!(snapshot["headWaitMs"].is_u64());
    assert_eq!(snapshot["running"].as_array().unwrap().len(), 1);
    assert_eq!(snapshot["running"][0]["repo"], "test-repo");
    assert_eq!(snapshot["running"][0]["command"], "cargo test");
    assert!(snapshot["running"][0]["elapsedMs"].is_u64());
    assert_eq!(std::fs::read(next).unwrap(), sequence);
    assert_eq!(
        std::fs::read_to_string(data.join("wait.jsonl")).unwrap(),
        log
    );
    assert!(waiter.try_acquire().unwrap().is_none());

    // PID 1 belongs to another account on an ordinary book run.
    if unsafe { libc::kill(1, 0) } != 0
        && std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    {
        let denied = serde_json::json!({
            "event": "acquired",
            "runId": "1-2",
            "timestampEpochMs": 2,
            "repo": "other-account",
            "command": "cargo build",
        });
        let mut logfile = std::fs::OpenOptions::new()
            .append(true)
            .open(data.join("wait.jsonl"))
            .unwrap();
        writeln!(logfile, "{denied}").unwrap();
        let output = fixture_cli(home.path(), false)
            .args(["status", "--json"])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let snapshot: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(
            snapshot["running"][0]["repo"], "test-repo",
            "EPERM on a stale PID must not hide the actual holder"
        );
    }

    // Two plausible records for a single held slot leave its identity unknown.
    let parent = unsafe { libc::getppid() };
    let extra = serde_json::json!({
        "event": "acquired",
        "runId": format!("{parent:x}-{:x}", acquired.as_nanos()),
        "timestampEpochMs": acquired.as_millis(),
        "repo": "other-repo",
        "command": "cargo check",
    });
    let mut logfile = std::fs::OpenOptions::new()
        .append(true)
        .open(data.join("wait.jsonl"))
        .unwrap();
    writeln!(logfile, "{extra}").unwrap();
    drop(logfile);
    let output = fixture_cli(home.path(), false)
        .args(["status", "--json"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let snapshot: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        snapshot["running"],
        serde_json::json!([{ "repo": null, "command": null, "elapsedMs": null }])
    );
}

#[test]
fn status_does_not_initialise_state() {
    let home = support::fixture();
    let output = fixture_cli(home.path(), false)
        .args(["status", "--json"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let snapshot: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        snapshot,
        serde_json::json!({
            "slots": 1, "running": [], "waiting": 0, "headWaitMs": null
        })
    );
    assert!(!home.path().join(".cache").exists());
}

#[test]
fn explicit_separator_still_runs_a_payload_named_status() {
    use std::os::unix::fs::PermissionsExt as _;

    let home = support::fixture();
    let payload = home.path().join("status");
    std::fs::write(
        &payload,
        "#!/bin/sh\n[ \"$1\" = \"--json\" ] && exit 37\nexit 38\n",
    )
    .unwrap();
    std::fs::set_permissions(payload, std::fs::Permissions::from_mode(0o700)).unwrap();
    let system = std::env::var_os("PATH").unwrap_or_default();
    let path = std::env::join_paths(
        std::iter::once(home.path().to_owned()).chain(std::env::split_paths(&system)),
    )
    .unwrap();
    let output = fixture_cli(home.path(), false)
        .env("PATH", path)
        .args(["--", "status", "--json"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(37), "{output:?}");
}

#[test]
fn high_or_unreadable_load_does_not_block_and_is_recorded() {
    for (load, expected) in [
        ("90", serde_json::json!(90.0)),
        ("invalid", serde_json::Value::Null),
    ] {
        let home = support::fixture();
        configure_admission(home.path(), 1);
        std::fs::write(home.path().join("load1"), load).unwrap();
        let mut command = support::harness_command();
        command
            .arg("--cli-fixture")
            .arg(home.path())
            .args(["controlled-load", "--", "/bin/echo", "payload"])
            .env("GITHUB_ACTIONS", "false")
            .process_group(0)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = supervisor::spawn(&mut command).unwrap();
        let completed = wait_for_child(&mut child);
        if completed.is_none() {
            unsafe { libc::kill(child.id() as i32, libc::SIGTERM) };
        }
        let output = child.wait_with_output().unwrap();
        assert!(
            completed.is_some_and(|status| status.success()),
            "load {load} prevented admission: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(output.stdout, b"payload\n");
        let log = std::fs::read_to_string(
            home.path()
                .join(".cache/develop-tools/heavy-check/wait.jsonl"),
        )
        .unwrap();
        let event: serde_json::Value = log
            .lines()
            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
            .find(|row| row["event"] == "acquired")
            .expect("wait log contains the acquisition");
        assert_eq!(event["load1"], expected);
        assert!(event["lockWaitMs"].is_u64());
    }
}

#[test]
fn configured_second_slot_runs_while_the_legacy_slot_is_held() {
    let home = support::fixture();
    configure_admission(home.path(), 2);
    let source = support::Source {
        account: home.path().into(),
        home: None,
    };
    let state = state::prepare(&source, &StateLayout::default(), &NativeFilesystem).unwrap();
    assert_eq!(
        unsafe { libc::flock(state.slot().as_raw_fd(), libc::LOCK_EX) },
        0
    );
    let mut command = fixture_cli(home.path(), false);
    command
        .args(["--"])
        .arg(support::harness_executable())
        .arg("--cli-fixture")
        .arg(home.path())
        .args(["real", "--", "/bin/sh", "-c", "exit 0"]);
    let mut child = supervisor::spawn(&mut command).unwrap();
    let completed = wait_for_child(&mut child);
    // Release the fixture lock and reap even on the single-slot implementation.
    drop(state);
    if completed.is_none() && wait_for_child(&mut child).is_none() {
        unsafe { libc::kill(child.id() as i32, libc::SIGTERM) };
    }
    let output = child.wait_with_output().unwrap();
    assert!(
        completed.is_some_and(|status| status.success()),
        "second slot did not run while the first was held: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn wait_until_event(reader: &mut BufReader<UnixStream>, event: &str) -> serde_json::Value {
    reader
        .get_ref()
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    loop {
        let mut line = String::new();
        assert_ne!(
            reader.read_line(&mut line).unwrap(),
            0,
            "worker exited before {event}"
        );
        let row: serde_json::Value = serde_json::from_str(&line).unwrap();
        if row["event"] == event {
            return row;
        }
    }
}

fn wait_until_queued(stream: UnixStream) -> u64 {
    wait_until_event(&mut BufReader::new(stream), "queued")["ticket"]
        .as_u64()
        .unwrap()
}

#[test]
fn queued_head_rereads_slots_and_parallelism_without_losing_fifo_order() {
    let home = support::fixture();
    configure_admission(home.path(), 1);
    let source = support::Source {
        account: home.path().into(),
        home: None,
    };
    let state = state::prepare(&source, &StateLayout::default(), &NativeFilesystem).unwrap();
    assert_eq!(
        unsafe { libc::flock(state.slot().as_raw_fd(), libc::LOCK_EX) },
        0
    );
    let spawn = |script: &str| {
        let mut command = fixture_cli(home.path(), false);
        command
            .stdin(Stdio::piped())
            .env_remove("CARGO_BUILD_JOBS")
            .env_remove("NEXTEST_TEST_THREADS")
            .env_remove("DEVELOP_TEST_WORKERS")
            .args(["--", "/bin/sh", "-c", script]);
        let reader = events(&mut command);
        let child = supervisor::spawn(&mut command).unwrap();
        (child, wait_until_queued(reader))
    };
    let (mut first, first_ticket) = spawn(
        r#"read release; printf '%s:%s:%s' "$CARGO_BUILD_JOBS" "$NEXTEST_TEST_THREADS" "$DEVELOP_TEST_WORKERS""#,
    );
    let (mut second, second_ticket) = spawn("printf second");
    let policy = home
        .path()
        .join(".config/develop-tools/heavy-check-slot.json");
    std::fs::write(
        &policy,
        r#"{"slots":2,"cargoBuildJobs":6,"nextestTestThreads":4}"#,
    )
    .unwrap();
    // The first worker may hold slot 2, but its payload stays in read until
    // its stdin is released. A younger worker cannot use that slot first.
    let younger_waited = wait_for_child(&mut second).is_none();
    drop(first.stdin.take());
    let admitted_with_legacy_held = wait_for_child(&mut first).is_some();
    drop(state);
    let output = first.wait_with_output().unwrap();
    let next = second.wait_with_output().unwrap();
    assert!(first_ticket < second_ticket);
    assert!(younger_waited);
    assert!(admitted_with_legacy_held, "{output:?}");
    assert_eq!(output.stdout, b"6:4:4");
    assert_eq!(next.stdout, b"second");
}

#[test]
fn queued_head_keeps_last_valid_settings_when_the_policy_breaks() {
    let home = support::fixture();
    configure_admission(home.path(), 1);
    let policy = home
        .path()
        .join(".config/develop-tools/heavy-check-slot.json");
    std::fs::write(&policy, r#"{"slots":1,"cargoBuildJobs":5}"#).unwrap();
    let source = support::Source {
        account: home.path().into(),
        home: None,
    };
    let state = state::prepare(&source, &StateLayout::default(), &NativeFilesystem).unwrap();
    assert_eq!(
        unsafe { libc::flock(state.slot().as_raw_fd(), libc::LOCK_EX) },
        0
    );
    let mut command = fixture_cli(home.path(), false);
    command.env_remove("CARGO_BUILD_JOBS").args([
        "--",
        "/bin/sh",
        "-c",
        r#"printf '%s' "$CARGO_BUILD_JOBS""#,
    ]);
    let stream = events(&mut command);
    let mut child = supervisor::spawn(&mut command).unwrap();
    wait_until_queued(stream);

    std::fs::write(policy, "{").unwrap();
    drop(state);
    let status = wait_for_child(&mut child);
    if status.is_none() {
        let _ = child.kill();
    }
    let output = child.wait_with_output().unwrap();
    assert!(status.is_some_and(|status| status.success()), "{output:?}");
    assert_eq!(output.stdout, b"5");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("keeping the last valid"),
        "{output:?}"
    );
}

#[test]
fn shrinking_counts_retired_holders_and_preserves_their_inherited_capability() {
    use develop_tools_core::heavy_check::queue::Ticket;
    use std::io::Write;
    use std::os::fd::OwnedFd;
    let home = support::fixture();
    configure_admission(home.path(), 2);
    let source = support::Source {
        account: home.path().into(),
        home: None,
    };
    let legacy = state::prepare(&source, &StateLayout::default(), &NativeFilesystem).unwrap();
    assert_eq!(
        unsafe { libc::flock(legacy.slot().as_raw_fd(), libc::LOCK_EX) },
        0
    );

    let mut command = fixture_cli(home.path(), false);
    command.stdin(Stdio::piped()).args(["--", "/bin/sh", "-c",
        r#"read start; "$1" --cli-fixture "$2" real -- /bin/sh -c 'exit 0'; result=$?; echo "$result"; read done; exit "$result""#,
        "fixture"])
        .arg(support::harness_executable()).arg(home.path());
    let mut holder_events = BufReader::new(events(&mut command));
    let mut holder = supervisor::spawn(&mut command).unwrap();
    wait_until_event(&mut holder_events, "acquired");

    // Keep the waiter from refreshing the old policy while the legacy slot is
    // released. Only the head ticket can refresh and acquire a slot.
    let barrier = Ticket::register(
        state::prepare(&source, &StateLayout::default(), &NativeFilesystem).unwrap(),
    )
    .unwrap();
    let (waiter_stderr, stderr_writer) = UnixStream::pair().unwrap();
    let mut command = fixture_cli(home.path(), true);
    command.args(["--", "/bin/sh", "-c", "exit 0"]);
    command.stderr(Stdio::from(OwnedFd::from(stderr_writer)));
    let event_stream = events(&mut command);
    let mut waiter = supervisor::spawn(&mut command).unwrap();
    drop(command);
    let ticket = wait_until_queued(event_stream);
    configure_admission(home.path(), 1);
    drop(legacy);
    drop(barrier);
    let mut waiter_stderr = BufReader::new(waiter_stderr);
    let waited_with_only_retired_holder = wait_for_head_heartbeats(&mut waiter_stderr, ticket);
    holder
        .stdin
        .as_mut()
        .unwrap()
        .write_all(b"start\n")
        .unwrap();
    drop(holder.stdin.take());
    let nested = holder.wait_with_output().unwrap();
    let admitted = wait_for_child(&mut waiter);
    if admitted.is_none() {
        let _ = waiter.kill();
    }
    let output = waiter.wait_with_output().unwrap();
    let mut stderr = String::new();
    waiter_stderr.read_to_string(&mut stderr).unwrap();
    assert!(
        matches!(waited_with_only_retired_holder, Ok(true)),
        "waiter did not remain queued at the head: {waited_with_only_retired_holder:?}; {stderr}"
    );
    assert!(nested.status.success(), "{nested:?}");
    assert_eq!(nested.stdout, b"0\n");
    assert!(
        admitted.is_some_and(|status| status.success()),
        "{output:?}; {stderr}"
    );
}

fn wait_for_head_heartbeats(
    reader: &mut BufReader<UnixStream>,
    ticket: u64,
) -> std::io::Result<bool> {
    let head_suffix = format!("; head ticket={ticket}");
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let mut line = String::new();
    let mut heartbeats = 0;
    while heartbeats < 2 {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        if remaining.is_zero() {
            return Ok(false);
        }
        reader.get_ref().set_read_timeout(Some(remaining))?;
        line.clear();
        if reader.read_line(&mut line)? == 0 || line.starts_with("acquired after ") {
            return Ok(false);
        }
        if line.starts_with("still waiting after ") && line.trim_end().ends_with(&head_suffix) {
            // The first heartbeat can see the new head after an attempt
            // blocked by the barrier. The next confirms an attempt as head.
            heartbeats += 1;
        }
    }
    Ok(true)
}

fn wait_for_child(child: &mut std::process::Child) -> Option<std::process::ExitStatus> {
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    while std::time::Instant::now() < deadline {
        if let Some(status) = child.try_wait().unwrap() {
            return Some(status);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    None
}

#[test]
fn completed_family_releases_slot_while_detached_child_is_alive() {
    use std::io::{Read, Write};
    use std::net::Shutdown;
    use std::os::fd::OwnedFd;
    use std::os::unix::net::UnixStream;
    use std::time::Duration;

    let home = support::fixture();
    let (mut peer, payload) = UnixStream::pair().unwrap();
    peer.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut command = fixture_cli(home.path(), false);
    command
        .arg("--")
        .arg(support::harness_executable())
        .arg("--detach-slot-child")
        .stdin(OwnedFd::from(payload.try_clone().unwrap()))
        .stdout(OwnedFd::from(payload));
    let mut first = supervisor::spawn(&mut command).unwrap();
    drop(command);

    let mut ready = [0; b"detached\n".len()];
    peer.read_exact(&mut ready).expect("detached child ready");
    assert_eq!(&ready, b"detached\n");
    assert_eq!(
        wait_for_child(&mut first).and_then(|status| status.code()),
        Some(1),
        "first run must finish while the detached child is still waiting for input"
    );

    let mut next =
        supervisor::spawn(fixture_cli(home.path(), false).args(["--", "/usr/bin/true"])).unwrap();
    let finish_while_detached = wait_for_child(&mut next);

    peer.write_all(b"alive\n").unwrap();
    let mut echo = [0; b"alive\n".len()];
    peer.read_exact(&mut echo)
        .expect("detached child still alive");
    assert_eq!(&echo, b"alive\n");
    peer.shutdown(Shutdown::Write).unwrap();
    assert_eq!(
        peer.read(&mut echo).unwrap(),
        0,
        "detached child closed its side"
    );

    // Reap the waiter on the failing path too, now that the child holding the
    // descriptor has exited. This cleanup cannot turn a late acquisition green.
    if finish_while_detached.is_none() && wait_for_child(&mut next).is_none() {
        next.kill().unwrap();
        next.wait().unwrap();
    }
    assert!(
        finish_while_detached.is_some_and(|status| status.success()),
        "second run did not acquire the slot before the detached child was released"
    );
}

#[test]
fn heartbeat_is_stderr_only_and_stops_on_acquire() {
    let home = support::fixture();
    let source = support::Source {
        account: home.path().into(),
        home: None,
    };
    let state = state::prepare(&source, &StateLayout::default(), &NativeFilesystem).unwrap();
    assert_eq!(
        unsafe { libc::flock(state.slot().as_raw_fd(), libc::LOCK_EX) },
        0
    );
    let mut c = fixture_cli(home.path(), true);
    c.args(["--", "/bin/sh", "-c", "printf body; sleep 0.1"]);
    let event_read = events(&mut c);
    let mut child = supervisor::spawn(&mut c).unwrap();
    drop(c);
    let stderr = child.stderr.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let reader = std::thread::spawn(move || {
        let mut lines = Vec::new();
        for line in BufReader::new(stderr).lines() {
            let line = line.unwrap();
            if line.contains("still waiting") {
                let _ = tx.send(line.clone());
            }
            lines.push(line);
        }
        lines
    });
    let first = rx.recv_timeout(Duration::from_secs(5));
    let second = rx.recv_timeout(Duration::from_secs(5));
    // Release before any assertions so even a broken heartbeat cannot strand a waiter.
    unsafe {
        libc::flock(state.slot().as_raw_fd(), libc::LOCK_UN);
    }
    let output = child.wait_with_output().unwrap();
    let lines = reader.join().unwrap();
    assert!(output.status.success(), "{lines:?}");
    assert!(first.unwrap().contains("after 30s; head ticket=1"));
    assert!(second.unwrap().contains("after 60s; head ticket=1"));
    assert_eq!(output.stdout, b"body");
    let acquired = lines
        .iter()
        .position(|s| s.starts_with("acquired after"))
        .unwrap();
    assert!(
        lines[acquired + 1..]
            .iter()
            .all(|s| !s.contains("still waiting"))
    );
    let ev = read_events(event_read);
    assert_eq!(
        ev.iter()
            .map(|v| v["event"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["queued", "acquired", "completed"]
    );
}

#[test]
fn broken_event_channel_preserves_result() {
    for code in [0, 3, 75] {
        let home = support::fixture();
        let mut c = fixture_cli(home.path(), false);
        c.args(["/bin/sh", "-c", &format!("exit {code}")]);
        let peer = events(&mut c);
        drop(peer);
        let output = supervisor::spawn(&mut c)
            .unwrap()
            .wait_with_output()
            .unwrap();
        assert_eq!(
            output.status.code(),
            Some(if code == 75 { 1 } else { code })
        );
    }
}

#[test]
fn headless_context_isolated_even_when_account_root_writable() {
    let root = support::fixture();
    let sandbox = support::directory(&root.path().join("sandbox"));
    let mut c = fixture_cli(root.path(), false);
    c.env("HOME", &sandbox)
        .env_remove("NEXTEST_TEST_THREADS")
        .env_remove("DEVELOP_TEST_WORKERS")
        .args([
            "--executor-context=headless-sandbox",
            "--",
            "/bin/sh",
            "-c",
            r#"printf '%s:%s' "${NEXTEST_TEST_THREADS-unset}" "${DEVELOP_TEST_WORKERS-unset}""#,
        ]);
    let read = events(&mut c);
    let output = supervisor::spawn(&mut c)
        .unwrap()
        .wait_with_output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"8:8");
    let ev = read_events(read);
    assert_eq!(ev.last().unwrap()["context"], "headless-sandbox");
    assert_eq!(ev.last().unwrap()["isolated"], true);
    assert!(!root.path().join(".cache").exists());
    let log =
        std::fs::read_to_string(sandbox.join(state::STATE_RELATIVE).join("wait.jsonl")).unwrap();
    let row: serde_json::Value = serde_json::from_str(&log).unwrap();
    assert_eq!(row["event"], "completed");
    assert_eq!(row["context"], "headless-sandbox");
    assert_eq!(row["isolated"], true);
    assert!(
        sandbox
            .join(".cache/develop-tools/heavy-check/slot.lock")
            .is_file()
    );
}

#[test]
fn headless_state_refusal_reports_the_reason_and_a_safe_next_action() {
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};

    let root = support::fixture();
    let physical = support::directory(&root.path().join("physical"));
    let alias = root.path().join("alias");
    symlink(&physical, &alias).unwrap();
    let home = support::directory(&physical.join("home"));
    let output_for = |home: &std::path::Path| {
        cli(false)
            .env("HOME", home)
            .args([
                "--executor-context=headless-sandbox",
                "--",
                "/bin/echo",
                "body",
            ])
            .output()
            .unwrap()
    };
    let unsafe_mode = support::directory(&physical.join("shared"));
    fs::set_permissions(&unsafe_mode, fs::Permissions::from_mode(0o1777)).unwrap();
    let shared_home = support::directory(&unsafe_mode.join("home"));

    for (home, component, code, action) in [
        (
            alias.join("home"),
            alias,
            "state_ancestor_symlink",
            "use a physical path with no symlink components",
        ),
        (
            shared_home,
            unsafe_mode,
            "state_ancestor_writable",
            "use a private directory outside group- or other-writable ancestors",
        ),
    ] {
        let output = output_for(&home);
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert_eq!(output.status.code(), Some(0), "{stderr}");
        assert_eq!(output.stdout, b"body\n", "{stderr}");
        let diagnostic = stderr
            .lines()
            .find(|line| line.contains(code))
            .unwrap_or_else(|| panic!("{stderr}"));
        assert!(diagnostic.contains(&format!("{component:?}")), "{stderr}");
        assert!(diagnostic.contains(action), "{stderr}");
        assert!(diagnostic.contains("set HOME"), "{stderr}");
        assert!(diagnostic.contains("running without a slot"), "{stderr}");
        assert!(!stderr.contains("tests not run"), "{stderr}");
        assert!(!stderr.contains(&home.display().to_string()), "{stderr}");
    }

    let output = output_for(&home);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(output.stdout, b"body\n");
}

#[test]
fn unmapped_root_and_home_owners_warn_and_run_without_a_slot() {
    for marker in [None, Some("invalid-fd")] {
        let home = support::fixture();
        let mut command = support::harness_command();
        command
            .arg("--cli-fixture")
            .arg(home.path())
            .arg("unmapped-ancestors")
            .env("GITHUB_ACTIONS", "false")
            .process_group(0)
            .env_remove("NEXTEST_TEST_THREADS")
            .env_remove("DEVELOP_TEST_WORKERS")
            .args([
                "--",
                "/bin/sh",
                "-c",
                r#"printf 'PAYLOAD_RAN:%s:%s' "${NEXTEST_TEST_THREADS-unset}" "${DEVELOP_TEST_WORKERS-unset}"; exit 37"#,
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(marker) = marker {
            command.env("DEVELOP_HEAVY_CHECK_SLOT_FD", marker);
        }
        let read = events(&mut command);
        let output = command.output().unwrap();
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert_eq!(output.status.code(), Some(37), "{stderr}");
        assert_eq!(output.stdout, b"PAYLOAD_RAN:8:8");
        let warnings: Vec<_> = stderr
            .lines()
            .filter(|line| line.contains("warning:"))
            .collect();
        assert_eq!(warnings.len(), 1, "{stderr}");
        assert!(warnings[0].contains("heavy_check_state_owner"), "{stderr}");
        assert!(warnings[0].contains("running without a slot"), "{stderr}");
        assert!(!stderr.contains("tests not run"), "{stderr}");
        assert!(!home.path().join(".cache").exists());
        let events = read_events(read);
        assert!(events.iter().all(|event| event["event"] != "acquired"));
        assert!(events.iter().all(|event| event["event"] != "queued"));
        let end = events.last().unwrap();
        assert_eq!(end["event"], "completed");
        assert_eq!(end["executed"], true);
        assert_eq!(end["rawExit"], 37);
        assert_eq!(end["context"], "state-unavailable");
    }
}

#[test]
fn raw_status_and_private_diagnostics() {
    for (script, result, raw, signal) in [
        ("exit 75", 1, Some(75), None),
        ("exit 130", 130, Some(130), None),
        ("kill -TERM $$", 143, None, Some(15)),
    ] {
        let home = support::fixture();
        let mut c = fixture_cli(home.path(), false);
        c.env("PRIVATE_CONNECTION", "secret-connection-value")
            .args(["/bin/sh", "-c", script, "secret-argv-value"]);
        let read = events(&mut c);
        let output = supervisor::spawn(&mut c)
            .unwrap()
            .wait_with_output()
            .unwrap();
        let ev = read_events(read);
        let end = ev.last().unwrap();
        assert_eq!(output.status.code(), Some(result));
        assert_eq!(end["rawExit"].as_i64(), raw);
        assert_eq!(end["rawSignal"].as_i64(), signal);
        assert_eq!(end["executed"], true);
        assert_eq!(end["result"], result);
        let logs = String::from_utf8(output.stderr).unwrap() + &format!("{ev:?}");
        assert!(!logs.contains("secret-"));
    }
}

#[test]
fn ci_never_prepares_state_and_unsafe_cache_is_never_used() {
    use std::os::unix::fs::symlink;
    let home = support::fixture();
    let sandbox = support::directory(&home.path().join("sandbox"));
    symlink(&sandbox, home.path().join(".cache")).unwrap();
    let mut local = fixture_cli(home.path(), false);
    local
        .env("HOME", &sandbox)
        .args(["/bin/sh", "-c", "printf local"]);
    let read = events(&mut local);
    let output = supervisor::spawn(&mut local)
        .unwrap()
        .wait_with_output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(output.stdout, b"local");
    assert!(String::from_utf8_lossy(&output.stderr).contains("running without a slot"));
    let ev = read_events(read);
    assert_eq!(ev.last().unwrap()["event"], "completed");
    assert_eq!(ev.last().unwrap()["executed"], true);
    assert!(!sandbox.join(".cache").exists());
    let mut ci = fixture_cli(home.path(), false);
    ci.env("GITHUB_ACTIONS", "true")
        .args(["/bin/sh", "-c", "printf ci; exit 75"]);
    let read = events(&mut ci);
    let output = supervisor::spawn(&mut ci)
        .unwrap()
        .wait_with_output()
        .unwrap();
    assert_eq!(output.status.code(), Some(75));
    assert_eq!(output.stdout, b"ci");
    let ev = read_events(read);
    assert!(ev.iter().all(|e| e["event"] != "queued"));
    assert_eq!(ev.last().unwrap()["context"], "ci");
}

#[test]
fn actual_wrapper_retains_slot_when_helper_closes_fd() {
    let home = support::fixture();
    let executable = support::harness_command().get_program().to_owned();
    let mut first = cli(false);
    first
        .env("HOME", home.path())
        .arg("--executor-context=headless-sandbox")
        .arg(&executable)
        .arg("--close-slot-helper")
        .arg(home.path())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut first = supervisor::spawn(&mut first).unwrap();
    let limit = std::time::Instant::now();
    while !home.path().join("closed-fd-descendant").exists()
        && limit.elapsed() < Duration::from_secs(3)
    {
        std::thread::sleep(Duration::from_millis(10));
    }
    let ready = home.path().join("closed-fd-descendant").exists();
    let mut second = cli(false);
    second
        .env("HOME", home.path())
        .args([
            "--executor-context=headless-sandbox",
            "/bin/sh",
            "-c",
            "printf second",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut second = supervisor::spawn(&mut second).unwrap();
    std::thread::sleep(Duration::from_millis(150));
    let first_live = first.try_wait().unwrap().is_none();
    let second_live = second.try_wait().unwrap().is_none();
    std::fs::write(home.path().join("release-closed-fd"), b"release").unwrap();
    let first = first.wait_with_output().unwrap();
    let second = second.wait_with_output().unwrap();
    assert!(ready, "{first:?}");
    assert!(first_live, "wrapper released before descendant stopped");
    assert!(second_live, "next wrapper acquired while descendant lived");
    assert!(first.status.success(), "{first:?}");
    assert!(second.status.success(), "{second:?}");
    assert_eq!(second.stdout, b"second");
}

#[test]
fn public_argv_stdin_and_help_are_transparent() {
    use std::io::Write;
    let home = support::fixture();
    for arg in ["--help", "--version"] {
        let output = supervisor::spawn(
            cli(false)
                .env("HOME", home.path())
                .arg(arg)
                .stdout(Stdio::piped()),
        )
        .unwrap()
        .wait_with_output()
        .unwrap();
        assert!(output.status.success());
        if arg == "--help" {
            let help = String::from_utf8_lossy(&output.stdout);
            for text in [
                "~/.config/develop-tools/heavy-check-slot.json",
                "~/.cache/develop-tools/heavy-check/wait.jsonl",
                "load is recorded only",
            ] {
                assert!(help.contains(text), "{help}");
            }
        }
        assert!(!home.path().join(".cache").exists());
    }
    let executable = support::harness_command().get_program().to_owned();
    let mut c = cli(false);
    c.env("HOME", home.path())
        .args(["--executor-context=headless-sandbox", "--"])
        .arg(executable)
        .arg("--io-echo")
        .arg(home.path())
        .args(["", "--", "two words", "$HOME; secret"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = supervisor::spawn(&mut c).unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"refs heads\n\0\xff")
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let mut expected = Vec::new();
    for arg in ["", "--", "two words", "$HOME; secret"] {
        expected.extend_from_slice(&(arg.len() as u32).to_be_bytes());
        expected.extend_from_slice(arg.as_bytes());
    }
    expected.extend_from_slice(&u32::MAX.to_be_bytes());
    expected.extend_from_slice(b"refs heads\n\0\xff");
    assert_eq!(output.stdout, expected);
}

#[test]
fn authenticated_external_supervisor_needs_no_private_cli_protocol() {
    let home = support::fixture();
    let mut c = support::harness_command();
    c.arg("--cli-supervised")
        .arg(home.path())
        .arg(env!("CARGO_BIN_EXE_run-heavy-check"))
        .env("HOME", home.path())
        .env("GITHUB_ACTIONS", "false")
        .process_group(0)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let output = supervisor::spawn(&mut c)
        .unwrap()
        .wait_with_output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"external");
}

#[test]
fn home_alone_does_not_bypass_and_write_denial_is_distinct() {
    for (mode, context, isolated) in [
        ("real", "host", false),
        ("denied", "write-denial-fallback", true),
    ] {
        let home = support::fixture();
        let sandbox = support::directory(&home.path().join("sandbox"));
        let mut c = support::harness_command();
        c.args(["--cli-fixture"])
            .arg(home.path())
            .arg(mode)
            .env("HOME", &sandbox)
            .env("GITHUB_ACTIONS", "false")
            .process_group(0)
            .args(["/bin/sh", "-c", "exit 0"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let read = events(&mut c);
        let output = supervisor::spawn(&mut c)
            .unwrap()
            .wait_with_output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let ev = read_events(read);
        assert_eq!(ev.last().unwrap()["context"], context);
        if mode == "denied" {
            assert!(
                String::from_utf8_lossy(&output.stderr)
                    .contains("account state write denied (errno 30); using isolated HOME")
            );
        }
        assert_eq!(ev.last().unwrap()["isolated"], isolated);
        assert_eq!(sandbox.join(".cache").exists(), isolated);
    }
}

#[test]
fn terminal_ctrl_c_escalates_ignoring_payload_and_restores_foreground() {
    let home = support::fixture();
    let mut command = support::harness_command();
    command
        .arg("--pty-driver")
        .arg(home.path())
        .arg("ctrl-c")
        .env("HEAVY_CHECK_CLI", env!("CARGO_BIN_EXE_run-heavy-check"))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let output = supervisor::spawn(&mut command)
        .unwrap()
        .wait_with_output()
        .unwrap();
    if !home.path().join("cleanup-confirmed").is_file() {
        panic!("cleanup unconfirmed; retained {}", home.keep().display());
    }
    assert!(output.status.success(), "{output:?}");
}

#[test]
fn cancellation_before_admission_keeps_raw_signal_and_unexecuted_result() {
    let home = support::fixture();
    let source = support::Source {
        account: home.path().into(),
        home: None,
    };
    let state = state::prepare(&source, &StateLayout::default(), &NativeFilesystem).unwrap();
    assert_eq!(
        unsafe { libc::flock(state.slot().as_raw_fd(), libc::LOCK_EX) },
        0
    );
    let mut command = fixture_cli(home.path(), false);
    command.args(["/bin/sh", "-c", "printf must-not-run"]);
    let read = events(&mut command);
    let mut child = supervisor::spawn(&mut command).unwrap();
    let mut line = String::new();
    let mut stderr = BufReader::new(child.stderr.take().unwrap());
    stderr.read_line(&mut line).unwrap();
    assert!(line.starts_with("queued ticket="), "{line}");
    unsafe {
        libc::kill(child.id() as i32, libc::SIGTERM);
    }
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(143));
    assert!(output.stdout.is_empty());
    let ev = read_events(read);
    let end = ev.last().unwrap();
    assert_eq!(end["event"], "unavailable");
    assert_eq!(end["executed"], false);
    assert_eq!(end["rawSignal"], 15);
    assert_eq!(end["result"], 75);
}

#[test]
fn unknown_executor_context_is_usage_error_without_admission() {
    let home = support::fixture();
    let mut command = fixture_cli(home.path(), false);
    command.args(["--executor-context=unknown", "/bin/true"]);
    let output = supervisor::spawn(&mut command)
        .unwrap()
        .wait_with_output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(!home.path().join(".cache").exists());
}

#[test]
fn wait_log_pairs_a_compatible_acquisition_with_the_supervised_result() {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    let home = support::fixture();
    let repo = support::directory(&home.path().join("sample-repo"));
    assert!(
        develop_tools_core::git(&repo)
            .args(["init", "--quiet"])
            .status()
            .unwrap()
            .success()
    );
    let wrapper = repo.join("bin/_verify-body");
    fs::create_dir(wrapper.parent().unwrap()).unwrap();
    fs::write(&wrapper, "#!/bin/sh\nexit 75\n").unwrap();
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o700)).unwrap();

    let mut command = fixture_cli(home.path(), false);
    let event_stream = events(&mut command);
    let output = command
        .current_dir(&repo)
        .args([
            "--",
            "bin/_verify-body",
            "--heavy",
            "secret-fixture-fragment",
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1), "{output:?}");

    let log = fs::read_to_string(
        home.path()
            .join(".cache/develop-tools/heavy-check/wait.jsonl"),
    )
    .unwrap();
    let rows: Vec<serde_json::Value> = log
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let [acquired, complete] = &rows[..] else {
        panic!("expected acquisition and completion, got {rows:?}");
    };
    assert_eq!(acquired["event"], "acquired");
    assert!(acquired["timestampEpochMs"].is_u64());
    assert!(acquired["lockWaitMs"].is_u64());
    assert!(
        acquired
            .get("load1")
            .is_some_and(|value| value.is_number() || value.is_null())
    );

    assert_eq!(complete["event"], "completed");
    assert!(complete["timestampEpochMs"].is_u64());
    assert!(complete["checkMs"].is_u64());
    assert_eq!(complete["context"], "host");
    assert_eq!(complete["result"], 1);
    assert_eq!(complete["isolated"], false);
    assert_eq!(complete["reused"], false);
    assert!(acquired["runId"].as_str().is_some_and(|id| !id.is_empty()));
    assert_eq!(complete["runId"], acquired["runId"]);
    for row in &rows {
        assert_eq!(row["repo"], "sample-repo");
        assert_eq!(row["command"], "bin/_verify-body --heavy");
    }
    assert!(!log.contains("secret-fixture-fragment"));
    assert!(!log.contains(repo.to_str().unwrap()));
    for event in read_events(event_stream) {
        assert!(event.get("repo").is_none());
        assert!(event.get("command").is_none());
        assert!(event.get("runId").is_none());
    }
}

#[test]
fn wait_log_rotates_a_full_generation_without_copying_an_unknown_executable() {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;

    let home = support::fixture();
    let state = home.path().join(state::STATE_RELATIVE);
    drop(
        state::prepare(
            &support::Source {
                account: home.path().into(),
                home: None,
            },
            &StateLayout::default(),
            &NativeFilesystem,
        )
        .unwrap(),
    );

    let install = |path: &Path, content: &[u8], mode| {
        fs::write(path, content).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    };
    let current = state.join("wait.jsonl");
    let previous = state.join("wait.jsonl.1");
    let legacy = format!(
        "{:<127}\n",
        r#"{"event":"acquired","timestampEpochMs":0,"lockWaitMs":0,"load1":null}"#
    );
    let full = legacy.repeat(4 * 1024 * 1024 / legacy.len());
    install(&current, full.as_bytes(), 0o600);
    install(&previous, legacy.as_bytes(), 0o600);
    let mut reader = fs::File::open(&current).unwrap();

    let executable = home.path().join("secret-unknown-executable");
    install(&executable, b"#!/bin/sh\nexit 3\n", 0o700);
    let output = fixture_cli(home.path(), false)
        .arg("--")
        .arg(executable)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(3), "{output:?}");

    let mut snapshot = String::new();
    reader.read_to_string(&mut snapshot).unwrap();
    assert!(
        snapshot == full,
        "open reader did not retain the full generation"
    );
    assert!(
        fs::read_to_string(previous).unwrap() == full,
        "rotation did not save exactly the full generation"
    );
    let log = fs::read_to_string(current).unwrap();
    assert!(log.len() < 1024);
    assert!(!log.contains("secret-unknown-executable"));
    let rows: Vec<serde_json::Value> = log
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["command"], "other");
    assert_eq!(rows[1]["result"], 3);
}

#[test]
fn unsafe_wait_log_does_not_change_the_payload_result_or_write_through_a_symlink() {
    use std::fs;

    let home = support::fixture();
    drop(
        state::prepare(
            &support::Source {
                account: home.path().into(),
                home: None,
            },
            &StateLayout::default(),
            &NativeFilesystem,
        )
        .unwrap(),
    );

    let target = home.path().join("sentinel");
    fs::write(&target, b"unchanged\n").unwrap();
    let log = home.path().join(state::STATE_RELATIVE).join("wait.jsonl");
    std::os::unix::fs::symlink(&target, &log).unwrap();

    let output = fixture_cli(home.path(), false)
        .args(["--", "/bin/sh", "-c", "exit 9"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(9), "{output:?}");
    assert_eq!(fs::read(target).unwrap(), b"unchanged\n");
    assert!(fs::symlink_metadata(log).unwrap().is_symlink());
    assert!(String::from_utf8_lossy(&output.stderr).contains("heavy-check wait record:"));
}

#[test]
fn unknown_leading_option_stops_with_usage_before_any_state_is_written() {
    for args in [
        vec!["--status"],
        vec!["-x", "true"],
        vec!["--executor-context=headless-sandbox", "--status"],
    ] {
        let home = support::fixture();
        let output = fixture_cli(home.path(), false)
            .args(&args)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2), "{args:?}: {output:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("run-heavy-check status [--json]"),
            "{args:?}: {stderr}"
        );
        assert!(output.stdout.is_empty(), "{args:?}: {output:?}");
        assert!(
            !home.path().join(".cache").exists(),
            "{args:?}: no ticket or state may be created"
        );
    }
}

#[test]
fn options_after_the_separator_or_the_command_reach_the_payload() {
    use std::os::unix::fs::PermissionsExt as _;

    let home = support::fixture();
    let payload = home.path().join("--weird");
    std::fs::write(&payload, "#!/bin/sh\nexit 42\n").unwrap();
    std::fs::set_permissions(payload, std::fs::Permissions::from_mode(0o700)).unwrap();
    let system = std::env::var_os("PATH").unwrap_or_default();
    let path = std::env::join_paths(
        std::iter::once(home.path().to_owned()).chain(std::env::split_paths(&system)),
    )
    .unwrap();
    let run = |args: &[&str]| {
        fixture_cli(home.path(), false)
            .env("PATH", &path)
            .args(args)
            .output()
            .unwrap()
    };
    let output = run(&["--", "sh", "-c", "exit 41", "-x"]);
    assert_eq!(output.status.code(), Some(41), "{output:?}");
    let output = run(&["sh", "-c", "exit 43", "-x"]);
    assert_eq!(output.status.code(), Some(43), "{output:?}");
    let output = run(&["--", "--weird"]);
    assert_eq!(output.status.code(), Some(42), "{output:?}");
}
