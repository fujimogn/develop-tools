#[allow(dead_code)]
mod support;

use std::process::Command;

#[test]
fn protocol_queries_name_the_supported_versions_without_writing_state() {
    let home = tempfile::tempdir().unwrap();
    for (version, code) in [
        ("1", Some(0)),
        ("2", Some(1)),
        ("one", Some(2)),
        ("0", Some(2)),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_run-test-ramdisk"))
            .args(["--supports-protocol", version])
            .env("HOME", home.path())
            .current_dir(home.path())
            .output()
            .unwrap();
        assert_eq!(output.status.code(), code, "{version}: {output:?}");
        assert!(output.stdout.is_empty(), "{output:?}");
    }
    assert_eq!(home.path().read_dir().unwrap().count(), 0);
}

#[test]
fn protocol_version_lists_one_supported_version_per_line() {
    let home = tempfile::tempdir().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_run-test-ramdisk"))
        .arg("--protocol-version")
        .env("HOME", home.path())
        .current_dir(home.path())
        .output()
        .unwrap();

    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"1\n");
    assert!(output.stderr.is_empty(), "{output:?}");
    assert_eq!(home.path().read_dir().unwrap().count(), 0);
}

#[test]
fn help_explains_usage_and_effects_without_writing_state() {
    let home = tempfile::tempdir().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_run-test-ramdisk"))
        .arg("--help")
        .env("HOME", home.path())
        .current_dir(home.path())
        .output()
        .unwrap();

    assert!(output.status.success(), "{output:?}");
    let help = String::from_utf8(output.stdout).unwrap();
    for section in ["Usage:", "Default:", "Writes:", "Exit:"] {
        assert!(help.contains(section), "{help}");
    }
    assert!(help.contains("--protocol-version"), "{help}");
    assert_eq!(home.path().read_dir().unwrap().count(), 0);
}

#[test]
fn invalid_requests_never_start_the_callback() {
    for arguments in [
        &[
            "--protocol",
            "2",
            "--size-mib",
            "1",
            "--repo",
            "demo",
            "--check",
            "unit",
        ][..],
        &[
            "--protocol",
            "1",
            "--size-mib",
            "0",
            "--repo",
            "demo",
            "--check",
            "unit",
        ],
        &[
            "--protocol",
            "1",
            "--size-mib",
            "6145",
            "--repo",
            "demo",
            "--check",
            "unit",
        ],
        &[
            "--protocol",
            "1",
            "--size-mib",
            "1",
            "--repo",
            "../demo",
            "--check",
            "unit",
        ],
        &[
            "--protocol",
            "1",
            "--size-mib",
            "1",
            "--repo",
            "demo",
            "--check",
            "unit--all",
        ],
        &["--protocol", "1", "--size-mib", "1", "--repo", "demo"],
        &[
            "--protocol",
            "1",
            "--size-mib",
            "1",
            "--repo",
            "demo",
            "--check",
            "unit",
            "--fixture",
            "test-data",
            "--fixture",
            "test-data",
        ],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_run-test-ramdisk"))
            .args(arguments)
            .args(["--", "/bin/sh", "-c", "printf called"])
            .env("CI", "true")
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2), "{arguments:?}: {output:?}");
        assert!(output.stdout.is_empty(), "{arguments:?}: {output:?}");
        assert!(!output.stderr.is_empty(), "{arguments:?}: {output:?}");
    }
}

#[test]
fn ci_preserves_tmpdir_and_runs_the_ssd_callback_once_with_original_argv() {
    assert_ssd_callback(Some("true"), "ci");
}

#[test]
fn timing_appends_to_the_requested_file_and_keeps_stderr_for_diagnostics() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("timing.log");
    std::fs::write(&path, "previous run\n").unwrap();

    for destination in [None, Some(root.path()), Some(path.as_path())] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_run-test-ramdisk"));
        command
            .args([
                "--protocol",
                "1",
                "--size-mib",
                "1",
                "--repo",
                "demo",
                "--check",
                "unit",
                "--",
                "/bin/echo",
                "callback",
            ])
            .env("CI", "true");
        if let Some(destination) = destination {
            command.env("DEVELOP_TEST_RAMDISK_TIMING", destination);
        } else {
            command.env_remove("DEVELOP_TEST_RAMDISK_TIMING");
        }
        let output = command.output().unwrap();
        assert!(output.status.success(), "{output:?}");
        assert_eq!(output.stdout, b"callback\n");
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(stderr.contains("run-test-ramdisk: ci:"), "{stderr}");
        assert!(!stderr.contains("timing:"), "{stderr}");
        let log = std::fs::read_to_string(&path).unwrap();
        if destination == Some(path.as_path()) {
            // One line per stage, named by the run so concurrent runs stay apart.
            let line = log
                .strip_prefix("previous run\nrun-test-ramdisk: timing: run=demo-unit-")
                .and_then(|line| line.strip_suffix("\n"))
                .unwrap_or_else(|| panic!("{log}"));
            let (pid, rest) = line.split_once(" stage=callback ms=").unwrap();
            assert!(pid.parse::<u32>().is_ok(), "{log}");
            assert!(rest.parse::<u128>().is_ok(), "{log}");
        } else {
            assert_eq!(log, "previous run\n");
        }
    }
}

#[cfg(target_os = "linux")]
#[test]
fn linux_preserves_tmpdir_and_runs_the_ssd_callback_once_with_original_argv() {
    assert_ssd_callback(None, "unsupported_platform");
}

fn assert_ssd_callback(ci: Option<&str>, reason: &str) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_run-test-ramdisk"));
    if let Some(value) = ci {
        command.env("CI", value);
    } else {
        command.env_remove("CI");
    }
    let output = command
        .args([
            "--protocol", "1", "--size-mib", "6144", "--repo", "demo", "--check", "unit",
            "--fixture", "test-data", "--", "/bin/sh", "-c",
            r#"printf 'ran\n[%s]\n[%s]\n%s\n%s\n%s\n%s\n%s\n' "$1" "$2" "$TMPDIR" "$DEVELOP_TEST_RAMDISK_MODE" "${DEVELOP_TEST_RAMDISK_SCRATCH-unset}" "${DEVELOP_TEST_RAMDISK_FIXTURE_TEST_DATA-unset}" "${DEVELOP_TEST_RAMDISK_FIXTURE_STALE-unset}"
exit 7"#,
            "fixture", "", "--keep=value with spaces",
        ])
        .env("TMPDIR", "/tmp/original scratch")
        .env("DEVELOP_TEST_RAMDISK_MODE", "ram")
        .env("DEVELOP_TEST_RAMDISK_SCRATCH", "/unexpected/scratch")
        .env("DEVELOP_TEST_RAMDISK_FIXTURE_TEST_DATA", "/unexpected/fixture")
        .env("DEVELOP_TEST_RAMDISK_FIXTURE_STALE", "/unexpected/undeclared")
        .output()
        .unwrap();

    assert_eq!(output.status.code(), Some(7), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains(reason),
        "{output:?}"
    );
    assert_eq!(
        output.stdout,
        b"ran\n[]\n[--keep=value with spaces]\n/tmp/original scratch\nssd\nunset\nunset\nunset\n"
    );
}

#[test]
fn outer_shared_slot_stops_an_unresponsive_callback_on_int_and_term() {
    use std::os::unix::process::CommandExt;
    use std::time::{Duration, Instant};

    for signal in [libc::SIGINT, libc::SIGTERM] {
        let home = support::fixture();
        let ready = home.path().join("callback-pid");
        let mut outer = develop_tools_core::heavy_check::supervisor::spawn(
            support::harness_command()
                .arg("--cli-fixture")
                .arg(home.path())
                .args(["real", "--", env!("CARGO_BIN_EXE_run-test-ramdisk")])
                .args([
                    "--protocol",
                    "1",
                    "--size-mib",
                    "1",
                    "--repo",
                    "example",
                    "--check",
                    "unit",
                    "--",
                    "/bin/sh",
                    "-c",
                    r#"trap '' INT TERM; printf '%s
' "$$" > "$1"; exec /bin/sleep 8"#,
                    "callback",
                ])
                .arg(&ready)
                .env("CI", "true")
                .env("GITHUB_ACTIONS", "false")
                .process_group(0),
        )
        .unwrap();
        let starting = Instant::now();
        let pid = loop {
            if let Ok(pid) = std::fs::read_to_string(&ready)
                .and_then(|value| value.trim().parse::<i32>().map_err(std::io::Error::other))
            {
                break pid;
            }
            if starting.elapsed() >= Duration::from_secs(4) || outer.try_wait().unwrap().is_some() {
                let _ = outer.kill();
                let _ = outer.wait();
                panic!("callback did not start");
            }
            std::thread::sleep(Duration::from_millis(10));
        };

        let stopping = Instant::now();
        assert_eq!(unsafe { libc::kill(outer.id() as i32, signal) }, 0);
        let status = loop {
            if let Some(status) = outer.try_wait().unwrap() {
                break status;
            }
            if stopping.elapsed() >= Duration::from_millis(4800) {
                let _ = outer.kill();
                let _ = outer.wait();
                panic!("callback stop exceeded its budget");
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        assert_eq!(status.code(), Some(128 + signal));
        assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ESRCH)
        );

        let log = std::fs::read_to_string(
            home.path()
                .join(develop_tools_core::heavy_check::state::STATE_RELATIVE)
                .join("wait.jsonl"),
        )
        .unwrap();
        let events: Vec<_> = log
            .lines()
            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap()["event"].clone())
            .collect();
        assert_eq!(events, ["acquired", "completed"]);
    }
}

/// Start the tool on SSD (CI) with `callback`, which receives a ready-file
/// path as `$1`, and wait until the callback wrote its PID there.
fn start_ssd_callback(
    root: &std::path::Path,
    callback: &str,
    configure: impl FnOnce(&mut Command),
) -> (std::process::Child, i32) {
    use std::time::{Duration, Instant};
    let ready = root.join("callback-pid");
    let mut command = Command::new(env!("CARGO_BIN_EXE_run-test-ramdisk"));
    command
        .args([
            "--protocol",
            "1",
            "--size-mib",
            "1",
            "--repo",
            "demo",
            "--check",
            "unit",
            "--",
            "/bin/sh",
            "-c",
            callback,
            "callback",
        ])
        .arg(&ready)
        .current_dir(root)
        .env("CI", "true")
        .stdin(std::process::Stdio::null());
    configure(&mut command);
    let mut tool = command.spawn().unwrap();
    let starting = Instant::now();
    let pid = loop {
        if let Ok(pid) = std::fs::read_to_string(&ready)
            .ok()
            .and_then(|value| value.strip_suffix('\n').map(str::to_owned))
            .and_then(|value| value.parse::<i32>().ok())
            .ok_or(())
        {
            break pid;
        }
        if starting.elapsed() >= Duration::from_secs(4) || tool.try_wait().unwrap().is_some() {
            let _ = tool.kill();
            let output = tool.wait_with_output().unwrap();
            panic!("callback did not start: {output:?}");
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    (tool, pid)
}

fn wait_within(
    tool: &mut std::process::Child,
    budget: std::time::Duration,
    leftover: i32,
) -> Option<std::process::ExitStatus> {
    let started = std::time::Instant::now();
    loop {
        if let Some(status) = tool.try_wait().unwrap() {
            return Some(status);
        }
        if started.elapsed() >= budget {
            let _ = tool.kill();
            let _ = tool.wait();
            unsafe { libc::kill(-leftover, libc::SIGKILL) };
            return None;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

fn process_gone(pid: i32) -> bool {
    (unsafe { libc::kill(pid, 0) }) == -1
        && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
}

#[test]
fn quit_is_forwarded_and_stops_the_callback() {
    let root = tempfile::tempdir().unwrap();
    let (mut tool, pid) = start_ssd_callback(
        root.path(),
        r#"printf '%s\n' "$$" > "$1"; exec /bin/sleep 8"#,
        |_| {},
    );
    assert_eq!(unsafe { libc::kill(tool.id() as i32, libc::SIGQUIT) }, 0);
    let status = wait_within(&mut tool, std::time::Duration::from_secs(4), pid)
        .expect("tool did not stop within its budget");
    let callback_gone = process_gone(pid);
    unsafe { libc::kill(pid, libc::SIGKILL) };
    assert_eq!(status.code(), Some(128 + libc::SIGQUIT), "{status:?}");
    assert!(callback_gone, "callback outlived the supervisor");
}

#[test]
fn an_inherited_ignored_hangup_stays_ignored_for_tool_and_callback() {
    use std::os::unix::process::CommandExt;
    let root = tempfile::tempdir().unwrap();
    let release = root.path().join("release");
    let (mut tool, pid) = start_ssd_callback(
        root.path(),
        r#"printf '%s\n' "$$" > "$1"; kill -HUP $$; while test ! -e release; do /bin/sleep 0.01; done; exit 7"#,
        |command| unsafe {
            // nohup: SIGHUP is ignored before exec.
            command.pre_exec(|| {
                libc::signal(libc::SIGHUP, libc::SIG_IGN);
                Ok(())
            });
        },
    );
    assert_eq!(unsafe { libc::kill(tool.id() as i32, libc::SIGHUP) }, 0);
    std::thread::sleep(std::time::Duration::from_millis(50));
    std::fs::write(&release, b"").unwrap();
    let status = wait_within(&mut tool, std::time::Duration::from_secs(4), pid)
        .expect("tool did not finish");
    assert_eq!(status.code(), Some(7), "{status:?}");
}

#[test]
fn a_closed_stderr_does_not_keep_the_callback_from_running() {
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    let output = Command::new(env!("CARGO_BIN_EXE_run-test-ramdisk"))
        .args([
            "--protocol",
            "1",
            "--size-mib",
            "1",
            "--repo",
            "demo",
            "--check",
            "unit",
            "--",
            "/bin/sh",
            "-c",
            "printf ran; exit 7",
        ])
        .env("CI", "true")
        .stderr(writer)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(7), "{output:?}");
    assert_eq!(output.stdout, b"ran");
}

/// Run the tool on SSD (CI) as a login shell's foreground job on a new
/// terminal, with `script` as its callback. Returns the exit status and
/// what the terminal showed.
fn run_on_a_terminal(script: &str) -> (std::process::ExitStatus, String) {
    use std::io::Read;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::process::CommandExt;
    use std::time::{Duration, Instant};

    let (mut master, slave) = unsafe {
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
    let mut command = Command::new(env!("CARGO_BIN_EXE_run-test-ramdisk"));
    command
        .args([
            "--protocol",
            "1",
            "--size-mib",
            "1",
            "--repo",
            "demo",
            "--check",
            "unit",
            "--",
            "/bin/sh",
            "-c",
            script,
        ])
        .env("CI", "true")
        .stdin(std::process::Stdio::from(slave.try_clone().unwrap()))
        .stdout(std::process::Stdio::from(slave.try_clone().unwrap()))
        .stderr(std::process::Stdio::from(slave.try_clone().unwrap()));
    unsafe {
        // A login shell's job: session leader, terminal in the foreground.
        command.pre_exec(move || {
            if libc::setsid() < 0 || libc::ioctl(terminal, libc::TIOCSCTTY as _, 0) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut tool = command.spawn().unwrap();
    drop(slave);
    let flags = unsafe { libc::fcntl(master.as_raw_fd(), libc::F_GETFL) };
    unsafe { libc::fcntl(master.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) };
    let started = Instant::now();
    let mut seen = Vec::new();
    let status = loop {
        let mut buffer = [0; 1024];
        if let Ok(size) = master.read(&mut buffer) {
            seen.extend_from_slice(&buffer[..size]);
        }
        if let Some(status) = tool.try_wait().unwrap() {
            break status;
        }
        if started.elapsed() >= Duration::from_secs(4) {
            let _ = tool.kill();
            let _ = tool.wait();
            panic!(
                "callback stalled on the terminal: {}",
                String::from_utf8_lossy(&seen)
            );
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let mut buffer = [0; 1024];
    while let Ok(size) = master.read(&mut buffer) {
        if size == 0 {
            break;
        }
        seen.extend_from_slice(&buffer[..size]);
    }
    (status, String::from_utf8_lossy(&seen).into_owned())
}

/// On SSD the terminal stays with the tool's job, as before the RAM volume
/// existed: Ctrl-Z stops the tool's job and gives the shell back, while the
/// callback runs in its own group. The RAM path's handover is tested in
/// `test_ramdisk::process`.
#[test]
fn an_ssd_callback_leaves_the_terminal_with_the_tool() {
    let (status, seen) = run_on_a_terminal(
        r#"printf 'groups:%s:%s\n' "$(ps -o tpgid= -p $$ | tr -d ' ')" "$(ps -o pgid= -p $$ | tr -d ' ')""#,
    );
    assert!(status.success(), "{status:?}: {seen}");
    let (foreground, own) = seen
        .lines()
        .find_map(|line| line.trim_end().strip_prefix("groups:"))
        .and_then(|groups| groups.split_once(':'))
        .unwrap_or_else(|| panic!("the callback printed no groups: {seen}"));
    assert!(!own.is_empty(), "{seen}");
    assert_ne!(
        foreground, own,
        "the SSD callback took the foreground: {seen}"
    );
}

#[test]
fn the_readme_lists_every_reason_code() {
    let readme =
        std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../README.md")).unwrap();
    for reason in develop_tools_core::test_ramdisk::Reason::ALL {
        assert!(
            readme.contains(&format!("| `{}` |", reason.code())),
            "README lacks {reason}"
        );
    }
}

#[test]
fn status_reports_in_json_and_rejects_unknown_flags() {
    let output = Command::new(env!("CARGO_BIN_EXE_run-test-ramdisk"))
        .args(["status", "--json"])
        .output()
        .unwrap();
    // The account's real reservations decide between 0, 3 and 4.
    assert!(
        matches!(output.status.code(), Some(0 | 3 | 4)),
        "{output:?}"
    );
    let status: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(status["version"], 1);
    assert_eq!(status["supported"], cfg!(target_os = "macos"), "{status}");
    assert!(status["reservations"].is_array());

    let output = Command::new(env!("CARGO_BIN_EXE_run-test-ramdisk"))
        .args(["status", "--watch"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .contains("invalid_arguments: status takes only --json")
    );
}
