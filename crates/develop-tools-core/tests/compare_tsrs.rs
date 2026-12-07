use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

struct Fixture {
    repo: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let repo = tempfile::tempdir().unwrap();
        fs::create_dir_all(repo.path().join("apps/web/src")).unwrap();
        Self { repo }
    }

    fn compiler(&self, name: &str, script: &str) -> PathBuf {
        let path = self.repo.path().join(name);
        fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        path
    }

    fn compare(&self, expectation: &str, tsc: &Path, tsrs: &Path) -> Output {
        self.compare_with_timeout(expectation, tsc, tsrs, "3000")
    }

    fn compare_with_timeout(
        &self,
        expectation: &str,
        tsc: &Path,
        tsrs: &Path,
        millis: &str,
    ) -> Output {
        Command::new(env!("CARGO_BIN_EXE_compare-tsrs"))
            .arg("--repo-root")
            .arg(self.repo.path())
            .args([
                "--cwd",
                "apps/web",
                "--expect",
                expectation,
                "--timeout-ms",
                millis,
                "--tsc",
            ])
            .arg(tsc)
            .arg("--pretty")
            .arg("false")
            .arg("--tsrs")
            .arg(tsrs)
            .arg("--pretty")
            .arg("false")
            .output()
            .unwrap()
    }
}

#[test]
fn compares_nonzero_diagnostics_from_the_same_working_directory() {
    let fixture = Fixture::new();
    let tsc = fixture.compiler(
        "tsc",
        "test \"$*\" = '--pretty false' || exit 90\nprintf '%s\n' 'src/entry.ts(7,3): error TS2322: type mismatch'\nexit 1",
    );
    let tsrs = fixture.compiler(
        "tsrs",
        "printf '%s\n' \"$PWD/src/entry.ts(7,9): error TS2322: type mismatch\" >&2\nexit 2",
    );
    let output = fixture.compare("diagnostics", &tsc, &tsrs);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["status"], "match");
    assert_eq!(report["tsc"]["exit"], 1);
    assert_eq!(report["tsrs"]["exit"], 2);
    assert_eq!(
        report["tsc"]["diagnostics"],
        serde_json::json!([{"kind": "file", "code": 2322, "file": "apps/web/src/entry.ts", "line": 7}])
    );
}

fn report(output: &Output, code: i32) -> serde_json::Value {
    assert_eq!(output.status.code(), Some(code), "{output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn normalizes_order_duplicates_and_continuations_but_keeps_global_diagnostics_distinct() {
    let fixture = Fixture::new();
    let tsc = fixture.compiler(
        "tsc",
        "printf '%s\n' 'error TS1111: global diagnostic' 'src/a.ts(1,2): error TS2322: mismatch' '  Type cannot be assigned.' 'src/b.ts(4,3): error TS2345: mismatch' 'src/a.ts(1,9): error TS2322: duplicate'\nexit 1",
    );
    let tsrs = fixture.compiler(
        "tsrs",
        "printf '%s\n' 'src/c.ts(6,3): error TS1111: located diagnostic' 'src/b.ts(4,6): error TS2345: mismatch' 'src/a.ts(1,5): error TS2322: mismatch' >&2\nexit 2",
    );
    let result = report(&fixture.compare("diagnostics", &tsc, &tsrs), 1);
    assert_eq!(result["status"], "diagnostic_mismatch");
    assert_eq!(result["tsc"]["diagnostics"].as_array().unwrap().len(), 3);
    assert_eq!(
        result["missing"],
        serde_json::json!([{"kind": "global", "code": 1111}])
    );
    assert_eq!(
        result["added"],
        serde_json::json!([{"kind":"file","code":1111,"file":"apps/web/src/c.ts","line":6}])
    );
}

#[test]
fn rejects_missing_or_unusable_diagnostic_output() {
    let fixture = Fixture::new();
    let valid = fixture.compiler(
        "tsc",
        "printf '%s\n' 'src/a.ts(1,1): error TS2322: mismatch'\nexit 1",
    );
    for (script, diagnostic) in [
        ("exit 2", "empty_diagnostics"),
        (
            "printf '%s\n' 'tsrs crashed unexpectedly'\nexit 2",
            "invalid_diagnostic_output",
        ),
        (
            "printf '%s\n' '  Orphaned continuation'\nexit 2",
            "invalid_diagnostic_output",
        ),
        (
            "printf '%s\n' 'src/a.ts(1,1): error TS2322: mismatch' '  error TSXX: malformed header'\nexit 2",
            "invalid_diagnostic_output",
        ),
        (
            "printf '%s\n' 'src/a.ts(0,1): error TS2322: wrong line'\nexit 2",
            "invalid_diagnostic_output",
        ),
        (
            "printf '%s\n' '../../../outside.ts(1,1): error TS2322: out of scope'\nexit 2",
            "invalid_diagnostic_output",
        ),
        (
            "printf '%s\n' 'error TS5023: Unknown compiler option.'\nexit 2",
            "compiler_setup_failed",
        ),
        (
            "printf '%s\n' 'error TS2688: Cannot find type definition file.'\nexit 2",
            "compiler_setup_failed",
        ),
        (
            "printf '%s\n' 'src/a.ts(1,1): error TS2322: mismatch'\nexit 42",
            "unexpected_exit",
        ),
        (
            "printf '%s\n' 'src/a.ts(1,1): error TS2322: mismatch'\nexit 0",
            "expected_type_failure",
        ),
    ] {
        let tsrs = fixture.compiler("tsrs", script);
        let result = report(&fixture.compare("diagnostics", &valid, &tsrs), 1);
        assert_eq!(result["status"], "check_failed", "{script}");
        assert_eq!(result["tsrs"]["reason"], diagnostic, "{script}");
    }
}

#[test]
fn requires_explicit_clean_expectation_for_empty_diagnostics() {
    let fixture = Fixture::new();
    let clean = fixture.compiler("clean", "exit 0");
    let failure = fixture.compiler("failing", "exit 2");
    let result = report(&fixture.compare("clean", &clean, &clean), 0);
    assert_eq!(result["status"], "match");
    assert_eq!(result["tsc"]["diagnostics"], serde_json::json!([]));
    assert_eq!(
        report(&fixture.compare("diagnostics", &clean, &clean), 1)["tsrs"]["reason"],
        "expected_type_failure"
    );
    assert_eq!(
        report(&fixture.compare("clean", &clean, &failure), 1)["tsrs"]["reason"],
        "expected_clean_exit"
    );
}

#[test]
fn records_spawn_failure_signal_and_timeout_separately() {
    let fixture = Fixture::new();
    let valid = fixture.compiler("clean", "exit 0");
    let signalled = fixture.compiler("signal", "kill -TERM $$");
    let slow = fixture.compiler("slow", "exec /bin/sleep 60");
    let nonexistent = fixture.repo.path().join("missing");
    let signal = report(&fixture.compare("clean", &valid, &signalled), 1);
    assert_eq!(signal["tsrs"]["reason"], "signal");
    assert_eq!(signal["tsrs"]["signal"], libc::SIGTERM);
    assert!(signal["tsrs"]["exit"].is_null());
    let failed = report(&fixture.compare("clean", &valid, &nonexistent), 1);
    assert_eq!(failed["tsrs"]["reason"], "spawn_failed");
    let timeout = report(
        &fixture.compare_with_timeout("clean", &valid, &slow, "100"),
        1,
    );
    assert_eq!(timeout["tsrs"]["reason"], "timeout");
    assert!(timeout["tsrs"]["exit"].is_null());
}

fn copy_fixture(source: &Path, target: &Path) {
    fs::create_dir_all(target).unwrap();
    for entry in fs::read_dir(source).unwrap() {
        let entry = entry.unwrap();
        let target = target.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_fixture(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).unwrap();
        }
    }
}

#[test]
#[ignore = "requires the pinned native TSC_BIN and TSRS_BIN; no compiler install in Rust CI"]
fn compares_sample_app_root_ui_check_and_web_with_real_compilers() {
    let tsc = std::env::var_os("TSC_BIN").expect("absolute path to TypeScript 7.0.2");
    let tsrs = std::env::var_os("TSRS_BIN").expect("absolute path to tsrs 7.1.0-beta.tsrs6");
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/tsrs/sample-app");
    for (cwd, path, before, after, line) in [
        (
            ".",
            "packages/domain/src/entities/addition-type.ts",
            "= ABSENCE_RESPONSE_ADDITION_CODE",
            "= 42",
            3,
        ),
        (
            "packages/ui-check",
            "packages/ui-check/store.ts",
            "id: \"item-1\"",
            "id: 42",
            11,
        ),
        (
            "apps/web",
            "apps/web/app/routes/child-detail.ts",
            "return params.childId",
            "return params.childId.length",
            4,
        ),
    ] {
        for expectation in ["clean", "diagnostics"] {
            let root = tempfile::tempdir().unwrap();
            copy_fixture(&fixture, root.path());
            let expected = if expectation == "diagnostics" {
                let file = root.path().join(path);
                let source = fs::read_to_string(&file).unwrap();
                assert_eq!(source.matches(before).count(), 1);
                fs::write(file, source.replace(before, after)).unwrap();
                serde_json::json!([{"kind":"file","code":2322,"file":path,"line":line}])
            } else {
                serde_json::json!([])
            };
            let args = [
                "-p",
                "tsconfig.json",
                "--pretty",
                "false",
                "--noEmit",
                "--checkers",
                "2",
            ];
            let mut command = Command::new(env!("CARGO_BIN_EXE_compare-tsrs"));
            command
                .arg("--repo-root")
                .arg(root.path())
                .args([
                    "--cwd",
                    cwd,
                    "--expect",
                    expectation,
                    "--timeout-ms",
                    "30000",
                    "--tsc",
                ])
                .arg(&tsc)
                .args(args);
            if cwd == "apps/web" {
                command
                    .arg("--tsBuildInfoFile")
                    .arg(root.path().join("tsc.tsbuildinfo"));
            }
            command
                .arg("--tsrs")
                .arg(&tsrs)
                .args(args)
                .args(["--fast", "false"]);
            if cwd == "apps/web" {
                command
                    .arg("--tsBuildInfoFile")
                    .arg(root.path().join("tsrs.tsbuildinfo"));
            }
            let result = report(&command.output().unwrap(), 0);
            let exits = if expectation == "clean" {
                (0, 0)
            } else {
                (1, 2)
            };
            assert_eq!(result["tsc"]["exit"], exits.0, "{cwd} {expectation}");
            assert_eq!(result["tsrs"]["exit"], exits.1, "{cwd} {expectation}");
            assert_eq!(
                result["tsc"]["diagnostics"], expected,
                "{cwd} {expectation}"
            );
            assert_eq!(
                result["tsrs"]["diagnostics"], expected,
                "{cwd} {expectation}"
            );
        }
    }
}
