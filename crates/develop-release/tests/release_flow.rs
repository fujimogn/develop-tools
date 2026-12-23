use develop_release::release_notes::{
    AiRuntime, BodySource, DeclaredNotes, FixedNotes, NotesPlan, ReleaseBody, annotate_release_tag,
    extract_release, prepare_notes, release_body,
};
use develop_tools_core::develop_tools_manifest::{NotesLanguage, NotesSource};
use island_llm::settings::Audience;
use island_llm::transport::{ApiRequest, ApiResponse, FailureKind, Transport, TransportError};
use std::cell::{Cell, RefCell};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Output};

struct Fixture {
    _temp: tempfile::TempDir,
    root: std::path::PathBuf,
}

impl Fixture {
    fn path(&self) -> &Path {
        &self.root
    }
}

fn git(root: &Path, args: &[&str]) -> String {
    let out = develop_tools_core::git(root).args(args).output().unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

fn declaration(root: &Path, integration_branch: Option<&str>, version_files: &str) {
    let branch = integration_branch
        .map(|branch| format!(",\n  \"integrationBranch\": \"{branch}\""))
        .unwrap_or_default();
    std::fs::create_dir_all(root.join(".config")).unwrap();
    std::fs::write(
        root.join(".config/develop-tools.json"),
        format!(
            "{{\n  \"release\": {{\n    \"versionFiles\": [{version_files}]\n  }}{branch}\n}}\n"
        ),
    )
    .unwrap();
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    std::fs::create_dir(&root).unwrap();
    let root_path = root.clone();
    let root = root.as_path();
    std::fs::create_dir(root.join("bin")).unwrap();
    std::fs::write(root.join("bin/.keep"), "").unwrap();
    std::fs::create_dir(root.join("tools")).unwrap();
    std::fs::create_dir_all(root.join("tools/stub/src")).unwrap();
    std::fs::write(
        root.join("package.json"),
        "{\"version\":\"0.1.0\",\"private\":true}\n",
    )
    .unwrap();
    std::fs::write(
        root.join("tools/Cargo.toml"),
        "[workspace]\nmembers = [\"stub\"]\n[workspace.package]\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    std::fs::write(
        root.join("tools/stub/Cargo.toml"),
        "[package]\nname = \"stub\"\nversion.workspace = true\nedition = \"2021\"\n",
    )
    .unwrap();
    std::fs::write(
        root.join("tools/Cargo.lock"),
        "version = 3\n\n[[package]]\nname = \"stub\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    std::fs::write(root.join("tools/stub/src/lib.rs"), "pub fn stub() {}\n").unwrap();
    declaration(
        root,
        Some("develop"),
        r#"{"path":"package.json","kind":"package-json"},{"path":"tools/Cargo.toml","kind":"cargo-workspace"},{"path":"tools/Cargo.lock","kind":"cargo-lock"}"#,
    );
    git(root, &["init", "-q", "-b", "main"]);
    git(root, &["config", "user.name", "Test"]);
    git(root, &["config", "user.email", "test@example.com"]);
    git(root, &["config", "commit.gpgsign", "false"]);
    git(root, &["config", "tag.gpgSign", "false"]);
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "initial"]);
    git(root, &["branch", "develop"]);
    Fixture {
        _temp: dir,
        root: root_path,
    }
}

fn git_fixture(dir: tempfile::TempDir, root: std::path::PathBuf) -> Fixture {
    let root_path = root.clone();
    let root = root.as_path();
    git(root, &["init", "-q", "-b", "main"]);
    git(root, &["config", "user.name", "Test"]);
    git(root, &["config", "user.email", "test@example.com"]);
    git(root, &["config", "commit.gpgsign", "false"]);
    git(root, &["config", "tag.gpgSign", "false"]);
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "initial"]);
    git(root, &["branch", "develop"]);
    Fixture {
        _temp: dir,
        root: root_path,
    }
}

fn bun_fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("bun-repo");
    std::fs::create_dir_all(root.join("packages/worker")).unwrap();
    std::fs::create_dir_all(root.join("bin")).unwrap();
    std::fs::create_dir_all(root.join("tools")).unwrap();
    std::fs::write(
        root.join("package.json"),
        "{\n  \"name\": \"bun-repo\",\n  \"version\": \"1.2.3\",\n  \"private\": true\n}\n",
    )
    .unwrap();
    std::fs::write(
        root.join("packages/worker/package.json"),
        "{\n  \"name\": \"worker\",\n  \"version\": \"1.2.3\"\n}\n",
    )
    .unwrap();
    declaration(
        &root,
        Some("develop"),
        r#"{"path":"package.json","kind":"package-json"},{"path":"packages/worker/package.json","kind":"package-json"}"#,
    );
    git_fixture(dir, root)
}

fn child_repo_fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("child-repo");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("package.json"), "{\"version\":\"1.2.3\"}\n").unwrap();
    std::fs::write(root.join("worker.json"), "{\"version\":\"1.2.3\"}\n").unwrap();
    declaration(
        &root,
        None,
        r#"{"path":"package.json","kind":"package-json"},{"path":"worker.json","kind":"package-json"}"#,
    );
    git_fixture(dir, root)
}

#[test]
fn version_guard_checks_child_repo_without_develop_meta_markers() {
    let dir = child_repo_fixture();
    let root = dir.path();
    assert!(!root.join("bin").exists());
    assert!(!root.join("tools").exists());

    let matching = check_version(root);
    assert!(
        matching.status.success(),
        "{}",
        String::from_utf8_lossy(&matching.stderr)
    );

    std::fs::write(root.join("package.json"), "{\"version\":\"1.2.4\"}\n").unwrap();
    let mismatched = check_version(root);
    assert!(!mismatched.status.success());
    assert!(String::from_utf8_lossy(&mismatched.stderr).contains("1.2.4"));
}

#[test]
fn version_guard_rejects_git_failure_inside_child_repo() {
    let dir = child_repo_fixture();
    let root = dir.path();
    std::fs::write(root.join(".git/HEAD"), "ref: refs/heads/missing\n").unwrap();
    let output = check_version(root);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("check-release-version:"));
}

#[test]
fn version_guard_rejects_git_launch_failure_inside_child_repo() {
    let dir = child_repo_fixture();
    let empty_path = tempfile::tempdir().unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_check-release-version"));
    develop_tools_core::strip_git_env(&mut command);
    let output = command
        .current_dir(dir.path())
        .env("PATH", empty_path.path())
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("git rev-parse を起動できません"));
}

#[test]
fn version_guard_soft_skips_outside_a_repo() {
    let dir = tempfile::tempdir().unwrap();
    let fake_bin = dir.path().join("fake-bin");
    std::fs::create_dir(&fake_bin).unwrap();
    let found = Command::new("/bin/sh")
        .args(["-c", "command -v git"])
        .output()
        .unwrap();
    assert!(found.status.success());
    let real_git = String::from_utf8(found.stdout).unwrap().trim().to_owned();
    let wrapper = fake_bin.join("git");
    std::fs::write(
        &wrapper,
        format!(
            "#!/bin/sh\nif [ \"$1\" = tag ]; then printf 'v9.9.9\\n'; exit 0; fi\nexec '{}' \"$@\"\n",
            real_git
        ),
    )
    .unwrap();
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_check-release-version"));
    develop_tools_core::strip_git_env(&mut command);
    let output = command
        .current_dir(dir.path())
        .env("PATH", &fake_bin)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stdout.is_empty());
    assert!(output.stderr.is_empty());
}

#[test]
fn release_commands_report_when_run_outside_a_repo() {
    let dir = tempfile::tempdir().unwrap();
    for args in [&["patch"][..], &["push"][..]] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_release"));
        develop_tools_core::strip_git_env(&mut command);
        let output = command.args(args).current_dir(dir.path()).output().unwrap();
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("Git repo の外"));
    }
}

#[test]
fn version_guard_rejects_broken_git_directory_reference() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(".git"), "gitdir: /nonexistent\n").unwrap();
    let output = check_version(dir.path());
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("check-release-version:"));
}

fn single_crate_fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("single-crate");
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::create_dir_all(root.join("bin")).unwrap();
    std::fs::create_dir_all(root.join("tools")).unwrap();
    std::fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"single-crate\"\nversion = \"1.2.3\"\nedition = \"2021\"\n",
    )
    .unwrap();
    std::fs::write(root.join("src/lib.rs"), "pub fn value() -> u8 { 1 }\n").unwrap();
    std::fs::write(
        root.join("Cargo.lock"),
        "version = 3\n\n[[package]]\nname = \"single-crate\"\nversion = \"1.2.3\"\n\n[[package]]\nname = \"single-crate\"\nversion = \"1.2.3\"\nsource = \"registry+https://example.invalid/index\"\n\n[[package]]\nname = \"dependency\"\nversion = \"9.8.7\"\n",
    )
    .unwrap();
    declaration(
        &root,
        Some("develop"),
        r#"{"path":"Cargo.toml","kind":"cargo-package"},{"path":"Cargo.lock","kind":"cargo-lock"}"#,
    );
    git_fixture(dir, root)
}

fn main_only_fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("main-only");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(root.join("bin")).unwrap();
    std::fs::create_dir_all(root.join("tools")).unwrap();
    std::fs::write(
        root.join("package.json"),
        "{\n  \"name\": \"main-only\",\n  \"version\": \"1.2.3\"\n}\n",
    )
    .unwrap();
    declaration(
        &root,
        None,
        r#"{"path":"package.json","kind":"package-json"}"#,
    );
    git_fixture(dir, root)
}

#[test]
fn release_fails_without_repo_pin() {
    let dir = fixture();
    let root = dir.path();
    git(root, &["switch", "-q", "develop"]);
    git(root, &["rm", "-q", ".config/develop-tools.json"]);
    git(root, &["commit", "-qm", "drop pin"]);
    let snapshot = || {
        (
            git(
                root,
                &["rev-parse", "refs/heads/develop", "refs/heads/main"],
            ),
            std::fs::read_to_string(root.join("package.json")).unwrap(),
            std::fs::read_to_string(root.join("tools/Cargo.toml")).unwrap(),
            git(root, &["status", "--porcelain"]),
        )
    };
    let before = snapshot();

    let output = release(root);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{stderr}");
    assert!(stderr.contains("integrationBranch"), "{stderr}");
    assert!(git(root, &["tag", "--list"]).is_empty());
    assert_eq!(snapshot(), before, "{stderr}");
}

fn release(root: &Path) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_release"));
    develop_tools_core::strip_git_env(&mut command);
    command
        .arg("patch")
        .current_dir(root)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap()
}

#[test]
fn release_patch_updates_child_repo_without_develop_meta_markers() {
    let dir = child_repo_fixture();
    let root = dir.path();
    assert!(!root.join("bin").exists());
    assert!(!root.join("tools").exists());
    git(root, &["switch", "develop"]);
    declaration(
        root,
        Some("develop"),
        r#"{"path":"package.json","kind":"package-json"},{"path":"worker.json","kind":"package-json"}"#,
    );
    git(root, &["add", ".config/develop-tools.json"]);
    git(root, &["commit", "-qm", "declare integration branch"]);

    let output = release(root);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        std::fs::read_to_string(root.join("package.json"))
            .unwrap()
            .contains("1.2.4")
    );
    assert!(
        std::fs::read_to_string(root.join("worker.json"))
            .unwrap()
            .contains("1.2.4")
    );
    assert_eq!(git(root, &["tag", "--points-at", "HEAD"]), "v1.2.4");
    assert_eq!(
        git(root, &["rev-parse", "main"]),
        git(root, &["rev-parse", "HEAD"])
    );
}

fn check_version(root: &Path) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_check-release-version"));
    develop_tools_core::strip_git_env(&mut command);
    command.current_dir(root).output().unwrap()
}

fn check_pushed(root: &Path, stdin: &str) -> Output {
    check_pushed_with(
        root,
        stdin,
        Command::new(env!("CARGO_BIN_EXE_check-release-version")),
    )
}

fn check_pushed_with(root: &Path, stdin: &str, mut command: Command) -> Output {
    use std::io::Write;
    develop_tools_core::strip_git_env(&mut command);
    let mut child = command
        .arg("--pre-push")
        .current_dir(root)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stdin.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

/// child repo の版 file 2 つを書き換えて commit し、その SHA を返す。
fn commit_version(root: &Path, version: &str) -> String {
    for file in ["package.json", "worker.json"] {
        std::fs::write(root.join(file), format!("{{\"version\":\"{version}\"}}\n")).unwrap();
    }
    git(root, &["commit", "-qam", version]);
    git(root, &["rev-parse", "HEAD"])
}

fn tag_line(tag: &str, sha: &str) -> String {
    format!("refs/tags/{tag} {sha} refs/tags/{tag} {}\n", "0".repeat(40))
}

#[test]
fn pushed_tag_whose_commit_declares_another_version_is_rejected() {
    let dir = child_repo_fixture();
    let root = dir.path();
    let first = git(root, &["rev-parse", "HEAD"]);
    git(root, &["tag", "v1.2.4", &first]);
    commit_version(root, "1.2.4");

    assert!(
        check_version(root).status.success(),
        "HEAD に tag が無いので stdin 無しの照合は通る"
    );
    let output = check_pushed(root, &tag_line("v1.2.4", &first));
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("v1.2.4") && stderr.contains("1.2.3"),
        "{stderr}"
    );
}

#[test]
fn annotated_head_tag_is_checked_against_the_version_files_and_main() {
    let dir = child_repo_fixture();
    let root = dir.path();
    git(root, &["tag", "-a", "-m", "本文", "v1.2.3"]);
    let output = check_version(root);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("OK (v1.2.3)"));

    git(root, &["tag", "-d", "v1.2.3"]);
    git(root, &["tag", "-a", "-m", "本文", "v1.2.4"]);
    let output = check_version(root);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("v1.2.4") && stderr.contains("1.2.3"),
        "{stderr}"
    );

    git(root, &["tag", "-d", "v1.2.4"]);
    git(root, &["checkout", "-qb", "feature"]);
    commit_version(root, "1.2.4");
    git(root, &["tag", "-a", "-m", "本文", "v1.2.4"]);
    let output = check_version(root);
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("main に含まれていません"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn pushed_tag_outside_main_is_rejected() {
    let dir = child_repo_fixture();
    let root = dir.path();
    git(root, &["checkout", "-qb", "feature"]);
    let feature = commit_version(root, "1.2.4");
    git(root, &["tag", "-a", "-m", "v1.2.4", "v1.2.4"]);
    let tag_object = git(root, &["rev-parse", "v1.2.4"]);
    assert_ne!(tag_object, feature);
    git(root, &["checkout", "-q", "main"]);

    let output = check_pushed(root, &tag_line("v1.2.4", &tag_object));
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("main に含まれていません"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn pushed_tags_matching_their_commit_on_main_pass() {
    let dir = child_repo_fixture();
    let root = dir.path();
    let first = git(root, &["rev-parse", "HEAD"]);
    git(root, &["tag", "v1.2.3", &first]);
    commit_version(root, "1.2.4");
    git(root, &["tag", "-a", "-m", "v1.2.4", "v1.2.4"]);
    let annotated = git(root, &["rev-parse", "v1.2.4"]);
    commit_version(root, "1.2.5");

    let stdin = tag_line("v1.2.3", &first) + &tag_line("v1.2.4", &annotated);
    let output = check_pushed(root, &stdin);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("v1.2.3") && stdout.contains("v1.2.4"),
        "{stdout}"
    );
}

#[test]
fn pushed_tag_is_named_by_the_remote_ref() {
    let dir = child_repo_fixture();
    let root = dir.path();
    let head = git(root, &["rev-parse", "HEAD"]);
    git(root, &["tag", "v1.2.3", &head]);
    let zero = "0".repeat(40);
    for local_ref in ["refs/tags/v1.2.3", "HEAD"] {
        let output = check_pushed(
            root,
            &format!("{local_ref} {head} refs/tags/v9.9.9 {zero}\n"),
        );
        assert!(!output.status.success(), "{local_ref}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("v9.9.9"),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[test]
fn pushed_tag_reads_workspace_members_written_with_dot_segments() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("workspace");
    std::fs::create_dir_all(root.join("tools/app")).unwrap();
    std::fs::write(
        root.join("tools/Cargo.toml"),
        "[workspace]\nmembers = [\"./app\"]\n[workspace.package]\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    std::fs::write(
        root.join("tools/app/Cargo.toml"),
        "[package]\nname = \"app\"\nversion.workspace = true\n",
    )
    .unwrap();
    std::fs::write(
        root.join("tools/Cargo.lock"),
        "version = 3\n\n[[package]]\nname = \"app\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    declaration(
        &root,
        None,
        r#"{"path":"tools/Cargo.toml","kind":"cargo-workspace"},{"path":"tools/Cargo.lock","kind":"cargo-lock"}"#,
    );
    let fixture = git_fixture(dir, root);
    let root = fixture.path();
    let head = git(root, &["rev-parse", "HEAD"]);
    git(root, &["tag", "v0.1.0", &head]);

    let output = check_pushed(root, &tag_line("v0.1.0", &head));
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn pushed_branch_and_tag_deletion_lines_are_skipped() {
    let dir = child_repo_fixture();
    let root = dir.path();
    let head = git(root, &["rev-parse", "HEAD"]);
    let zero = "0".repeat(40);
    let stdin = format!(
        "refs/heads/main {head} refs/heads/main {zero}\n(delete) {zero} refs/tags/v9.9.9 {head}\nrefs/tags/not-a-release {head} refs/tags/not-a-release {zero}\n"
    );
    let output = check_pushed(root, &stdin);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!String::from_utf8_lossy(&output.stdout).contains("v9.9.9"));

    // tag 以外の行だけでも、作業木の版 file の照合は今まで通り走る。
    std::fs::write(root.join("worker.json"), "{\"version\":\"9.9.9\"}\n").unwrap();
    assert!(!check_pushed(root, &stdin).status.success());
}

#[test]
fn release_refuses_a_branch_other_than_develop_without_writing() {
    let dir = fixture();
    let root = dir.path();
    let before = git(root, &["rev-parse", "HEAD"]);
    let output = release(root);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("develop"));
    assert_eq!(git(root, &["rev-parse", "HEAD"]), before);
    assert_eq!(git(root, &["rev-parse", "main"]), before);
    assert!(git(root, &["tag", "-l"]).is_empty());
}

#[test]
fn release_help_points_at_release_push_instead_of_a_manual_tag_push() {
    let output = Command::new(env!("CARGO_BIN_EXE_release"))
        .arg("--help")
        .output()
        .unwrap();
    assert!(output.status.success());
    let help = String::from_utf8_lossy(&output.stdout);
    assert!(help.contains("It does not push"), "{help}");
    assert!(help.contains("no remote push"), "{help}");
    assert!(help.matches("release push").count() >= 2, "{help}");
    assert!(!help.contains("git push origin"), "{help}");
}

#[test]
fn release_refuses_diverged_main_without_writing() {
    let dir = fixture();
    let root = dir.path();
    std::fs::write(root.join("main-only"), "main\n").unwrap();
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "main only"]);
    let main = git(root, &["rev-parse", "main"]);
    git(root, &["switch", "develop"]);
    let develop = git(root, &["rev-parse", "HEAD"]);
    let output = release(root);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("main"));
    assert_eq!(git(root, &["rev-parse", "main"]), main);
    assert_eq!(git(root, &["rev-parse", "develop"]), develop);
    assert!(git(root, &["tag", "-l"]).is_empty());
}

#[test]
fn release_refuses_missing_declared_package_json() {
    let dir = fixture();
    let root = dir.path();
    git(root, &["switch", "develop"]);
    std::fs::remove_file(root.join("package.json")).unwrap();
    git(root, &["add", "-u"]);
    git(root, &["commit", "-qm", "remove package.json"]);

    let before = git(root, &["rev-parse", "develop"]);
    let output = release(root);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("package.json"));
    assert_eq!(git(root, &["rev-parse", "develop"]), before);
    assert!(git(root, &["tag", "-l"]).is_empty());
}

#[test]
fn version_guard_checks_package_version_without_a_tag() {
    let dir = fixture();
    let root = dir.path();
    std::fs::write(root.join("package.json"), "{\"private\":true}\n").unwrap();
    assert!(
        !check_version(root).status.success(),
        "version 欠落は停止する"
    );

    std::fs::write(root.join("package.json"), "{\"version\":\"0.1.0\"}\n").unwrap();
    assert!(
        check_version(root).status.success(),
        "Cargo と一致すれば通す"
    );

    std::fs::write(root.join("package.json"), "{\"version\":\"0.2.0\"}\n").unwrap();
    assert!(!check_version(root).status.success(), "不一致は停止する");

    std::fs::remove_file(root.join("package.json")).unwrap();
    assert!(
        !check_version(root).status.success(),
        "宣言済み file の欠落は停止する"
    );
}

#[test]
fn release_refuses_package_json_without_version() {
    let dir = fixture();
    let root = dir.path();
    git(root, &["switch", "develop"]);
    std::fs::write(root.join("package.json"), "{\n  \"private\": true\n}\n").unwrap();
    git(root, &["add", "package.json"]);
    git(root, &["commit", "-qm", "package without version"]);
    let before = git(root, &["rev-parse", "develop"]);
    let main_before = git(root, &["rev-parse", "main"]);

    let output = release(root);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("package.json"));
    assert_eq!(git(root, &["rev-parse", "develop"]), before);
    assert_eq!(git(root, &["rev-parse", "main"]), main_before);
    assert!(git(root, &["tag", "-l"]).is_empty());
}

#[test]
fn release_refuses_package_version_mismatch_without_writing() {
    let dir = fixture();
    let root = dir.path();
    git(root, &["switch", "develop"]);
    std::fs::write(root.join("package.json"), "{\"version\":\"0.2.0\"}\n").unwrap();
    git(root, &["add", "package.json"]);
    git(root, &["commit", "-qm", "mismatched package version"]);
    let before = git(root, &["rev-parse", "develop"]);

    let output = release(root);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("package.json"));
    assert_eq!(git(root, &["rev-parse", "develop"]), before);
    assert_eq!(
        git(root, &["rev-parse", "main"]),
        git(root, &["rev-parse", "HEAD~"])
    );
    assert!(git(root, &["tag", "-l"]).is_empty());
}

#[test]
fn release_commits_matching_cargo_and_package_versions_without_reformatting() {
    let dir = fixture();
    let root = dir.path();
    git(root, &["switch", "develop"]);
    let package = "{\n\t\"name\": \"fixture\",\n\t\"version\" : \"0.1.0\",\n\t\"private\": true\n}";
    std::fs::write(root.join("package.json"), package).unwrap();
    git(root, &["add", "package.json"]);
    git(root, &["commit", "-qm", "matching package version"]);

    let output = release(root);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let released = git(root, &["rev-parse", "develop"]);
    assert_eq!(git(root, &["rev-parse", "main"]), released);
    assert_eq!(git(root, &["rev-parse", "v0.1.1"]), released);
    assert_eq!(
        std::fs::read_to_string(root.join("package.json")).unwrap(),
        package.replace("0.1.0", "0.1.1")
    );
    assert!(
        std::fs::read_to_string(root.join("tools/Cargo.toml"))
            .unwrap()
            .contains("version = \"0.1.1\"")
    );
    let changed = git(
        root,
        &[
            "diff-tree",
            "--no-commit-id",
            "--name-only",
            "-r",
            &released,
        ],
    );
    assert_eq!(
        changed.lines().collect::<Vec<_>>(),
        vec!["package.json", "tools/Cargo.lock", "tools/Cargo.toml"]
    );
}

#[test]
fn release_fast_forwards_main_and_tags_the_develop_commit_without_push() {
    let dir = fixture();
    let root = dir.path();
    let remote = tempfile::tempdir().unwrap();
    git(remote.path(), &["init", "--bare", "-q"]);
    git(
        root,
        &["remote", "add", "origin", remote.path().to_str().unwrap()],
    );
    git(root, &["push", "-q", "origin", "main", "develop"]);
    let remote_main = git(remote.path(), &["rev-parse", "refs/heads/main"]);
    let remote_develop = git(remote.path(), &["rev-parse", "refs/heads/develop"]);
    git(root, &["switch", "develop"]);
    let main_checkout = tempfile::tempdir().unwrap();
    git(
        root,
        &[
            "worktree",
            "add",
            "-q",
            main_checkout.path().to_str().unwrap(),
            "main",
        ],
    );
    let main_tree_before = std::fs::read(main_checkout.path().join("tools/Cargo.toml")).unwrap();
    std::fs::write(root.join("feature"), "feature\n").unwrap();
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "feature"]);

    let output = release(root);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let released = git(root, &["rev-parse", "develop"]);
    assert_eq!(git(root, &["rev-parse", "main"]), released);
    assert_eq!(git(root, &["rev-parse", "v0.1.1"]), released);
    assert_eq!(
        std::fs::read(main_checkout.path().join("tools/Cargo.toml")).unwrap(),
        main_tree_before
    );
    assert_eq!(
        git(remote.path(), &["rev-parse", "refs/heads/main"]),
        remote_main
    );
    assert_eq!(
        git(remote.path(), &["rev-parse", "refs/heads/develop"]),
        remote_develop
    );
    assert!(git(remote.path(), &["tag", "-l"]).is_empty());
    assert!(check_version(root).status.success());
}

/// tag の ref の更新だけを拒む hook を置き、main を進めた後の tag 作成を失敗させる。
fn reject_tag_refs(root: &Path) {
    let hook = root.join(".git/hooks/reference-transaction");
    std::fs::write(
        &hook,
        "#!/bin/sh\n[ \"$1\" = prepared ] || exit 0\nwhile read -r old new ref; do\n  case \"$ref\" in refs/tags/*) echo 'tag は拒否' >&2; exit 1 ;; esac\ndone\nexit 0\n",
    )
    .unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn release_reports_how_to_recreate_the_tag_when_main_advanced_without_it() {
    let dir = fixture();
    let root = dir.path();
    git(root, &["switch", "-q", "develop"]);
    let old_main = git(root, &["rev-parse", "main"]);
    reject_tag_refs(root);

    let output = release(root);

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{stderr}");
    let released = git(root, &["rev-parse", "develop"]);
    assert_ne!(released, old_main);
    assert_eq!(git(root, &["rev-parse", "main"]), released, "{stderr}");
    assert!(git(root, &["tag", "-l"]).is_empty());
    assert!(stderr.contains(&old_main), "{stderr}");
    assert!(
        stderr.contains(&format!("git tag v0.1.1 {released}")),
        "{stderr}"
    );
    assert!(stderr.contains("release push"), "{stderr}");
}

#[test]
fn release_from_linked_develop_worktree_updates_canonical_refs() {
    let dir = fixture();
    let root = dir.path();
    let linked = root.parent().unwrap().join("linked-develop");
    git(
        root,
        &["worktree", "add", "-q", linked.to_str().unwrap(), "develop"],
    );
    let output = release(&linked);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let released = git(&linked, &["rev-parse", "HEAD"]);
    assert_eq!(git(root, &["rev-parse", "main"]), released);
    assert_eq!(git(root, &["rev-parse", "v0.1.1"]), released);
}

#[test]
fn version_guard_rejects_a_matching_tag_outside_main() {
    let dir = fixture();
    let root = dir.path();
    git(root, &["switch", "develop"]);
    std::fs::write(root.join("feature"), "feature\n").unwrap();
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "feature"]);
    git(root, &["tag", "v0.1.0"]);
    assert!(!check_version(root).status.success());
}

#[test]
fn mismatched_tag_suggests_reissuing_with_release() {
    let dir = fixture();
    let root = dir.path();
    git(root, &["tag", "v0.1.1"]);
    let output = check_version(root);
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("release <patch | minor | major | x.y.z>")
    );
}

#[test]
fn detached_tag_checkout_can_check_the_fetched_main_ref() {
    let dir = fixture();
    let root = dir.path();
    let remote = tempfile::tempdir().unwrap();
    git(remote.path(), &["init", "--bare", "-q"]);
    git(
        root,
        &["remote", "add", "origin", remote.path().to_str().unwrap()],
    );
    git(root, &["push", "-q", "origin", "main"]);
    git(root, &["tag", "v0.1.0"]);
    git(root, &["switch", "--detach"]);
    git(root, &["branch", "-D", "main"]);
    assert!(!check_version(root).status.success());
    git(root, &["fetch", "origin", "main:refs/heads/main"]);
    assert!(check_version(root).status.success());
}

#[test]
fn bun_only_release_updates_declared_package_json_files() {
    let dir = bun_fixture();
    let root = dir.path();
    git(root, &["switch", "develop"]);

    let output = release(root);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let released = git(root, &["rev-parse", "HEAD"]);
    assert_eq!(git(root, &["rev-parse", "main"]), released);
    assert_eq!(git(root, &["rev-parse", "v1.2.4"]), released);
    assert_eq!(git(root, &["log", "-1", "--format=%s"]), "🔖 v1.2.4");
    assert!(check_version(root).status.success());
    assert!(
        std::fs::read_to_string(root.join("package.json"))
            .unwrap()
            .contains("\"version\": \"1.2.4\"")
    );
    assert!(
        std::fs::read_to_string(root.join("packages/worker/package.json"))
            .unwrap()
            .contains("\"version\": \"1.2.4\"")
    );
}

#[test]
fn single_crate_release_updates_only_its_lock_package() {
    let dir = single_crate_fixture();
    let root = dir.path();
    git(root, &["switch", "develop"]);

    let output = release(root);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        std::fs::read_to_string(root.join("Cargo.toml"))
            .unwrap()
            .contains("version = \"1.2.4\"")
    );
    let released = git(root, &["rev-parse", "HEAD"]);
    assert_eq!(git(root, &["rev-parse", "main"]), released);
    assert_eq!(git(root, &["rev-parse", "v1.2.4"]), released);
    let lock = std::fs::read_to_string(root.join("Cargo.lock")).unwrap();
    assert_eq!(git(root, &["log", "-1", "--format=%s"]), "🔖 v1.2.4");
    assert!(lock.contains("name = \"single-crate\"\nversion = \"1.2.4\""));
    assert!(lock.contains("name = \"single-crate\"\nversion = \"1.2.3\"\nsource = \"registry+https://example.invalid/index\""));
    assert!(lock.contains("name = \"dependency\"\nversion = \"9.8.7\""));
    assert!(check_version(root).status.success());
}

#[test]
fn toml_root_release_changes_only_the_top_level_version() {
    let dir = main_only_fixture();
    let root = dir.path();
    let plugin = "# plugin version\nversion = \"1.2.3\"\n\n[metadata]\nversion = \"9.9.9\"\n";
    std::fs::write(root.join("plugin.toml"), plugin).unwrap();
    declaration(
        root,
        None,
        r#"{"path":"package.json","kind":"package-json"},{"path":"plugin.toml","kind":"toml-root"}"#,
    );
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "declare plugin version"]);

    let output = release(root);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        std::fs::read_to_string(root.join("plugin.toml")).unwrap(),
        plugin.replacen("1.2.3", "1.2.4", 1)
    );
    assert!(check_version(root).status.success());
}

#[test]
fn version_guard_rejects_a_plugin_manifest_version_that_disagrees_with_cargo() {
    let dir = single_crate_fixture();
    let root = dir.path();
    git(root, &["switch", "develop"]);
    let plugin = "id = \"single-crate\"\nversion = \"1.2.3\"\nmin_herdr_version = \"0.9.3\"\n\n[[build]]\ncommand = [\"cargo\", \"build\"]\n";
    std::fs::write(root.join("herdr-plugin.toml"), plugin).unwrap();
    declaration(
        root,
        Some("develop"),
        r#"{"path":"Cargo.toml","kind":"cargo-package"},{"path":"herdr-plugin.toml","kind":"toml-root"},{"path":"Cargo.lock","kind":"cargo-lock"}"#,
    );
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "declare plugin manifest version"]);
    assert!(check_version(root).status.success());

    std::fs::write(
        root.join("herdr-plugin.toml"),
        plugin.replacen("1.2.3", "1.2.4", 1),
    )
    .unwrap();
    git(root, &["commit", "-qam", "bump only the plugin manifest"]);
    let output = check_version(root);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("herdr-plugin.toml"));
}

#[test]
fn workspace_fixture_releases_with_declared_workspace_and_lock_files() {
    let dir = fixture();
    let root = dir.path();
    git(root, &["switch", "develop"]);

    let output = release(root);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let released = git(root, &["rev-parse", "HEAD"]);
    assert_eq!(git(root, &["rev-parse", "main"]), released);
    assert_eq!(git(root, &["rev-parse", "v0.1.1"]), released);
    assert!(check_version(root).status.success());
    assert!(
        std::fs::read_to_string(root.join("tools/Cargo.toml"))
            .unwrap()
            .contains("version = \"0.1.1\"")
    );
}

/// `tools/` を持たず、repo root の Cargo.toml が workspace の Rust repo。
fn root_workspace_fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("root-workspace");
    for member in ["core", "cli"] {
        std::fs::create_dir_all(root.join("crates").join(member).join("src")).unwrap();
        std::fs::write(
            root.join("crates").join(member).join("Cargo.toml"),
            format!(
                "[package]\nname = \"{member}\"\nversion.workspace = true\nedition = \"2021\"\n"
            ),
        )
        .unwrap();
        std::fs::write(
            root.join("crates").join(member).join("src/lib.rs"),
            "pub fn value() -> u8 { 1 }\n",
        )
        .unwrap();
    }
    std::fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nmembers = [\"crates/core\", \"crates/cli\"]\nresolver = \"2\"\n\n[workspace.package]\nversion = \"2.0.0\"\n",
    )
    .unwrap();
    std::fs::write(
        root.join("Cargo.lock"),
        "version = 3\n\n[[package]]\nname = \"cli\"\nversion = \"2.0.0\"\n\n[[package]]\nname = \"core\"\nversion = \"2.0.0\"\n\n[[package]]\nname = \"dependency\"\nversion = \"2.0.0\"\nsource = \"registry+https://example.invalid/index\"\n",
    )
    .unwrap();
    declaration(
        &root,
        Some("develop"),
        r#"{"path":"Cargo.toml","kind":"cargo-workspace"},{"path":"Cargo.lock","kind":"cargo-lock"}"#,
    );
    git_fixture(dir, root)
}

#[test]
fn root_workspace_release_bumps_the_workspace_and_its_members_in_the_lock() {
    let dir = root_workspace_fixture();
    let root = dir.path();
    assert!(!root.join("tools").exists());
    git(root, &["switch", "develop"]);
    let member = std::fs::read_to_string(root.join("crates/core/Cargo.toml")).unwrap();

    let output = release(root);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let released = git(root, &["rev-parse", "HEAD"]);
    assert_eq!(git(root, &["rev-parse", "main"]), released);
    assert_eq!(git(root, &["rev-parse", "v2.0.1"]), released);
    assert_eq!(git(root, &["log", "-1", "--format=%s"]), "🔖 v2.0.1");
    assert!(
        std::fs::read_to_string(root.join("Cargo.toml"))
            .unwrap()
            .contains("[workspace.package]\nversion = \"2.0.1\"")
    );
    let lock = std::fs::read_to_string(root.join("Cargo.lock")).unwrap();
    assert!(
        lock.contains("name = \"cli\"\nversion = \"2.0.1\""),
        "{lock}"
    );
    assert!(
        lock.contains("name = \"core\"\nversion = \"2.0.1\""),
        "{lock}"
    );
    assert!(
        lock.contains("name = \"dependency\"\nversion = \"2.0.0\"\nsource"),
        "{lock}"
    );
    assert_eq!(
        std::fs::read_to_string(root.join("crates/core/Cargo.toml")).unwrap(),
        member
    );
    let changed = git(
        root,
        &[
            "diff-tree",
            "--no-commit-id",
            "--name-only",
            "-r",
            &released,
        ],
    );
    assert_eq!(
        changed.lines().collect::<Vec<_>>(),
        vec!["Cargo.lock", "Cargo.toml"]
    );
    assert!(check_version(root).status.success());
}

#[test]
fn version_guard_rejects_a_root_workspace_member_that_disagrees_in_the_lock() {
    let dir = root_workspace_fixture();
    let root = dir.path();
    git(root, &["switch", "develop"]);
    assert!(check_version(root).status.success());

    let lock = std::fs::read_to_string(root.join("Cargo.lock")).unwrap();
    std::fs::write(
        root.join("Cargo.lock"),
        lock.replacen(
            "name = \"core\"\nversion = \"2.0.0\"",
            "name = \"core\"\nversion = \"2.0.1\"",
            1,
        ),
    )
    .unwrap();
    git(
        root,
        &["commit", "-qam", "bump only one member in the lock"],
    );
    let before = git(root, &["rev-parse", "HEAD"]);

    let output = check_version(root);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("Cargo.lock"));
    let output = release(root);
    assert!(!output.status.success());
    assert_eq!(git(root, &["rev-parse", "HEAD"]), before);
    assert!(git(root, &["tag", "-l"]).is_empty());
}

#[test]
fn release_fails_when_the_declaration_has_no_version_files() {
    let dir = fixture();
    let root = dir.path();
    git(root, &["switch", "-q", "develop"]);
    std::fs::create_dir_all(root.join(".config")).unwrap();
    std::fs::write(
        root.join(".config/develop-tools.json"),
        "{\n  \"integrationBranch\": \"develop\"\n}\n",
    )
    .unwrap();
    git(root, &["commit", "-qam", "drop version files"]);
    let before = git(root, &["rev-parse", "HEAD"]);
    let cargo = std::fs::read_to_string(root.join("tools/Cargo.toml")).unwrap();

    let output = release(root);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{stderr}");
    assert!(stderr.contains("release"), "{stderr}");
    assert_eq!(git(root, &["rev-parse", "HEAD"]), before);
    assert_eq!(
        std::fs::read_to_string(root.join("tools/Cargo.toml")).unwrap(),
        cargo
    );
    assert!(git(root, &["tag", "-l"]).is_empty());
    // 版を持たない repo の push は止めず、飛ばした理由を 1 行出す。
    let checked = check_version(root);
    let checked_stderr = String::from_utf8_lossy(&checked.stderr);
    assert!(checked.status.success(), "{checked_stderr}");
    assert_eq!(checked_stderr.lines().count(), 1, "{checked_stderr}");
    assert!(
        checked_stderr.contains("release.versionFiles"),
        "{checked_stderr}"
    );
}

#[test]
fn main_integration_release_keeps_remote_refs_unchanged() {
    let dir = main_only_fixture();
    let root = dir.path();
    let remote = tempfile::tempdir().unwrap();
    git(remote.path(), &["init", "--bare", "-q"]);
    git(
        root,
        &["remote", "add", "origin", remote.path().to_str().unwrap()],
    );
    git(root, &["push", "-q", "origin", "main"]);
    let remote_main = git(remote.path(), &["rev-parse", "refs/heads/main"]);

    let output = release(root);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let released = git(root, &["rev-parse", "main"]);
    assert_eq!(git(root, &["rev-parse", "v1.2.4"]), released);
    assert_eq!(
        git(remote.path(), &["rev-parse", "refs/heads/main"]),
        remote_main
    );
    assert!(git(remote.path(), &["tag", "-l"]).is_empty());
}

#[test]
fn root_package_json_must_be_declared() {
    let dir = bun_fixture();
    let root = dir.path();
    git(root, &["switch", "develop"]);
    declaration(
        root,
        Some("develop"),
        r#"{"path":"packages/worker/package.json","kind":"package-json"}"#,
    );
    git(root, &["add", ".config/develop-tools.json"]);
    git(root, &["commit", "-qm", "omit root version declaration"]);
    let before = git(root, &["rev-parse", "HEAD"]);

    let output = release(root);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("package.json"));
    assert_eq!(git(root, &["rev-parse", "HEAD"]), before);
    assert!(git(root, &["tag", "-l"]).is_empty());
}

#[test]
fn unknown_version_file_kind_is_rejected_without_writing() {
    let dir = bun_fixture();
    let root = dir.path();
    git(root, &["switch", "develop"]);
    declaration(
        root,
        Some("develop"),
        r#"{"path":"package.json","kind":"unknown-kind"}"#,
    );
    git(root, &["add", ".config/develop-tools.json"]);
    git(root, &["commit", "-qm", "unknown version kind"]);
    let before = git(root, &["rev-parse", "HEAD"]);

    let output = release(root);
    assert!(!output.status.success());
    assert_eq!(git(root, &["rev-parse", "HEAD"]), before);
    assert!(git(root, &["tag", "-l"]).is_empty());
}

/// 版上げ前の照合が読む偽の `gh`。mode ごとに HEAD の dispatch の run と job を返し、呼び出しを記録する。
/// JSON の field は実際の `gh run list --json` と `gh run view --json jobs` の出力から写している。
fn platform_gh_script() -> &'static str {
    r#"#!/bin/sh
printf 'gh %s\n' "$*" >> "$RELEASE_PLATFORM_TEST_LOG"
mode=$RELEASE_PLATFORM_TEST_GH_MODE
commit=""
prev=""
for arg in "$@"; do
  [ "$prev" = "--commit" ] && commit=$arg
  prev=$arg
done
run() {
  if [ "$4" = "null" ]; then conclusion=null; else conclusion="\"$4\""; fi
  printf '{"conclusion":%s,"databaseId":%s,"event":"workflow_dispatch","headBranch":"develop","headSha":"%s","name":"%s","status":"%s","url":"https://github.com/o/r/actions/runs/%s"}' \
    "$conclusion" "$1" "$commit" "$2" "$3" "$1"
}
job() {
  printf '{"conclusion":"%s","databaseId":%s,"name":"%s","status":"completed","url":"https://github.com/o/r/actions/runs/1/job/%s"}' "$3" "$1" "$2" "$1"
}
green="$(job 901 'ci / platform (linux)' success),$(job 902 'ci / platform (macos)' success)"
case "$1 ${2-}" in
  "auth status") exit 0 ;;
  "run list")
    case "$mode" in
      norun) printf '[]\n' ;;
      # 古い順に返す。先頭を取ると古い #21 を読んで落ちるので、ID の最大で選ぶことを示せる。
      newer) printf '[%s,%s]\n' "$(run 21 CI completed failure)" "$(run 22 CI completed success)" ;;
      running) printf '[%s,%s]\n' "$(run 22 CI in_progress null)" "$(run 21 CI completed success)" ;;
      *) printf '[%s]\n' "$(run 21 CI completed success)" ;;
    esac
    ;;
  "run view")
    case "$mode:$3" in
      red:*) jobs="$(job 901 'ci / platform (linux)' success),$(job 902 'ci / platform (macos)' failure)" ;;
      newer:21) jobs="$(job 901 'ci / platform (linux)' success),$(job 902 'ci / platform (macos)' failure)" ;;
      macos-only:*) jobs="$(job 901 'ci / platform (linux)' failure),$(job 902 'ci / platform (macos)' success)" ;;
      bare:*) jobs="$(job 901 'platform (linux)' success),$(job 902 'platform (macos)' success)" ;;
      twice:*) jobs="$green,$(job 903 'other / platform (macos)' success)" ;;
      moved-head:*)
        git commit --allow-empty -qm 'concurrent integration commit' || exit 2
        jobs="$green"
        ;;
      *) jobs="$green" ;;
    esac
    printf '{"jobs":[%s]}\n' "$jobs"
    ;;
  *)
    echo "unexpected gh $*" >&2
    exit 2
    ;;
esac
"#
}

struct PlatformRepo {
    fixture: Fixture,
    log: std::path::PathBuf,
    bin: std::path::PathBuf,
}

/// `platforms` を宣言した（または宣言しない）repo を develop に置き、偽の `gh` を用意する。
fn platform_repo(platforms: Option<&str>) -> PlatformRepo {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("platform-repo");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("package.json"), "{\"version\":\"1.2.3\"}\n").unwrap();
    let declared = platforms
        .map(|list| {
            format!(
                ",\n  \"platforms\": {list},\n  \"release\": {{\"preflightWorkflow\": \"ci.yml\", \"versionFiles\": [{{\"path\":\"package.json\",\"kind\":\"package-json\"}}]}}"
            )
        })
        .unwrap_or_else(|| {
            ",\n  \"release\": {\"versionFiles\": [{\"path\":\"package.json\",\"kind\":\"package-json\"}]}".to_owned()
        });
    std::fs::create_dir_all(root.join(".config")).unwrap();
    std::fs::write(
        root.join(".config/develop-tools.json"),
        format!("{{\n  \"integrationBranch\": \"develop\"{declared}\n}}\n"),
    )
    .unwrap();
    let log = dir.path().join("gh.log");
    std::fs::write(&log, "").unwrap();
    let bin = dir.path().join("fake-bin");
    std::fs::create_dir(&bin).unwrap();
    std::fs::write(bin.join("gh"), platform_gh_script()).unwrap();
    std::fs::set_permissions(bin.join("gh"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let fixture = git_fixture(dir, root);
    git(fixture.path(), &["switch", "-q", "develop"]);
    PlatformRepo { fixture, log, bin }
}

fn release_with_platforms(repo: &PlatformRepo, mode: &str) -> Output {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let mut paths = vec![repo.bin.clone()];
    paths.extend(std::env::split_paths(&path));
    let mut command = Command::new(env!("CARGO_BIN_EXE_release"));
    develop_tools_core::strip_git_env(&mut command);
    command
        .arg("patch")
        .current_dir(repo.fixture.path())
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("PATH", std::env::join_paths(paths).unwrap())
        .env("RELEASE_PLATFORM_TEST_LOG", &repo.log)
        .env("RELEASE_PLATFORM_TEST_GH_MODE", mode)
        .output()
        .unwrap()
}

fn gh_calls(repo: &PlatformRepo) -> Vec<String> {
    std::fs::read_to_string(&repo.log)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect()
}

fn assert_released(repo: &PlatformRepo, output: &Output) {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let root = repo.fixture.path();
    assert_eq!(git(root, &["tag", "--points-at", "HEAD"]), "v1.2.4");
    assert!(
        std::fs::read_to_string(root.join("package.json"))
            .unwrap()
            .contains("1.2.4")
    );
}

/// 失敗した版上げは版 file・commit・tag を変えない。
fn assert_not_released(repo: &PlatformRepo, output: &Output) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(!output.status.success(), "版を上げてしまった: {stderr}");
    let root = repo.fixture.path();
    assert_eq!(git(root, &["tag", "--list"]), "", "{stderr}");
    assert_eq!(
        git(root, &["rev-parse", "develop"]),
        git(root, &["rev-parse", "main"])
    );
    assert!(
        std::fs::read_to_string(root.join("package.json"))
            .unwrap()
            .contains("1.2.3")
    );
    stderr
}

#[test]
fn release_bumps_when_every_declared_platform_job_is_green() {
    let repo = platform_repo(Some(r#"["linux", "macos"]"#));
    let output = release_with_platforms(&repo, "green");
    assert_released(&repo, &output);
    let calls = gh_calls(&repo);
    let head = git(repo.fixture.path(), &["rev-parse", "HEAD~1"]);
    let list = calls
        .iter()
        .find(|line| line.starts_with("gh run list "))
        .unwrap_or_else(|| panic!("{calls:?}"));
    for part in [
        "--workflow ci.yml",
        "--event workflow_dispatch",
        "--branch develop",
        &format!("--commit {head}"),
    ] {
        assert!(list.contains(part), "{list}");
    }
    assert!(
        calls.contains(&"gh run view 21 --json jobs".to_owned()),
        "{calls:?}"
    );
    assert!(
        !calls.iter().any(|line| line.starts_with("gh workflow run")),
        "版上げは dispatch しない: {calls:?}"
    );
}

#[test]
fn release_refuses_when_head_moves_during_github_preflight() {
    let repo = platform_repo(Some(r#"["linux"]"#));
    let root = repo.fixture.path();
    let checked = git(root, &["rev-parse", "HEAD"]);

    let output = release_with_platforms(&repo, "moved-head");

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{stderr}");
    assert!(stderr.contains("検査済みの SHA"), "{stderr}");
    assert_eq!(
        git(root, &["log", "-1", "--format=%s"]),
        "concurrent integration commit"
    );
    assert_eq!(git(root, &["rev-parse", "main"]), checked);
    assert_eq!(git(root, &["tag", "--list"]), "");
    assert_eq!(
        std::fs::read_to_string(root.join("package.json")).unwrap(),
        "{\"version\":\"1.2.3\"}\n"
    );
}

#[test]
fn release_refuses_when_one_platform_job_is_red() {
    let repo = platform_repo(Some(r#"["linux", "macos"]"#));
    let output = release_with_platforms(&repo, "red");
    let stderr = assert_not_released(&repo, &output);
    assert!(
        stderr.contains("ci / platform (macos) が failure"),
        "{stderr}"
    );
    assert!(stderr.contains("release check"), "{stderr}");
}

#[test]
fn release_judges_only_the_newest_run_when_an_older_one_failed() {
    let repo = platform_repo(Some(r#"["linux", "macos"]"#));
    let output = release_with_platforms(&repo, "newer");
    assert_released(&repo, &output);
    let calls = gh_calls(&repo);
    assert!(
        calls.contains(&"gh run view 22 --json jobs".to_owned()),
        "{calls:?}"
    );
    assert!(
        !calls.iter().any(|line| line.starts_with("gh run view 21")),
        "{calls:?}"
    );
}

#[test]
fn release_refuses_while_the_newest_run_is_still_running() {
    let repo = platform_repo(Some(r#"["linux", "macos"]"#));
    let output = release_with_platforms(&repo, "running");
    let stderr = assert_not_released(&repo, &output);
    assert!(stderr.contains("#22 がまだ in_progress"), "{stderr}");
    assert!(stderr.contains("release check の完了を待って"), "{stderr}");
}

#[test]
fn release_refuses_when_a_newly_declared_platform_has_no_job() {
    let repo = platform_repo(Some(r#"["linux", "macos", "windows"]"#));
    let output = release_with_platforms(&repo, "green");
    let stderr = assert_not_released(&repo, &output);
    assert!(
        stderr.contains("windows: platform (windows) の job がありません"),
        "{stderr}"
    );
}

#[test]
fn release_refuses_when_head_has_no_dispatched_run() {
    let repo = platform_repo(Some(r#"["linux", "macos"]"#));
    let output = release_with_platforms(&repo, "norun");
    let stderr = assert_not_released(&repo, &output);
    assert!(stderr.contains("dispatch の run がありません"), "{stderr}");
    assert!(stderr.contains("先に release check を実行"), "{stderr}");
}

#[test]
fn release_without_platforms_never_calls_gh() {
    let repo = platform_repo(None);
    let output = release_with_platforms(&repo, "red");
    assert_released(&repo, &output);
    assert!(gh_calls(&repo).is_empty(), "{:?}", gh_calls(&repo));
}

#[test]
fn release_with_only_macos_declared_ignores_the_linux_job() {
    let repo = platform_repo(Some(r#"["macos"]"#));
    let output = release_with_platforms(&repo, "macos-only");
    assert_released(&repo, &output);
}

#[test]
fn release_matches_platform_jobs_with_or_without_a_caller_prefix() {
    let nested = platform_repo(Some(r#"["linux", "macos"]"#));
    assert_released(&nested, &release_with_platforms(&nested, "green"));
    let bare = platform_repo(Some(r#"["linux", "macos"]"#));
    assert_released(&bare, &release_with_platforms(&bare, "bare"));
}

#[test]
fn release_refuses_when_two_jobs_match_one_platform() {
    let repo = platform_repo(Some(r#"["linux", "macos"]"#));
    let output = release_with_platforms(&repo, "twice");
    let stderr = assert_not_released(&repo, &output);
    assert!(
        stderr.contains("macos: platform (macos) に当たる job が 2 個"),
        "{stderr}"
    );
}

/// 刻印の宣言の有無だけを変えた Bun の repo。`CHANGELOG.md` は `None` なら置かない。
fn changelog_fixture(stamp: bool, changelog: Option<&str>) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("changelog-repo");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        root.join("package.json"),
        "{\n  \"name\": \"changelog-repo\",\n  \"version\": \"1.2.3\"\n}\n",
    )
    .unwrap();
    let stamp = if stamp {
        ",\n    \"changelogStamp\": true"
    } else {
        ""
    };
    std::fs::create_dir_all(root.join(".config")).unwrap();
    std::fs::write(
        root.join(".config/develop-tools.json"),
        format!(
            "{{\n  \"release\": {{\n    \"versionFiles\": [{{\"path\":\"package.json\",\"kind\":\"package-json\"}}]{stamp}\n  }},\n  \"integrationBranch\": \"develop\"\n}}\n"
        ),
    )
    .unwrap();
    if let Some(changelog) = changelog {
        std::fs::write(root.join("CHANGELOG.md"), changelog).unwrap();
    }
    let fixture = git_fixture(dir, root);
    git(fixture.path(), &["switch", "develop"]);
    git(
        fixture.path(),
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/owner/repo.git",
        ],
    );
    fixture
}

/// 読めない CHANGELOG.md（同名 directory）を置いた Bun の repo。
fn unreadable_changelog_fixture(stamp: bool) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("changelog-repo");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        root.join("package.json"),
        "{\n  \"name\": \"changelog-repo\",\n  \"version\": \"1.2.3\"\n}\n",
    )
    .unwrap();
    let stamp = if stamp {
        ",\n    \"changelogStamp\": true"
    } else {
        ""
    };
    std::fs::create_dir_all(root.join(".config")).unwrap();
    std::fs::write(
        root.join(".config/develop-tools.json"),
        format!(
            "{{\n  \"release\": {{\n    \"versionFiles\": [{{\"path\":\"package.json\",\"kind\":\"package-json\"}}]{stamp}\n  }},\n  \"integrationBranch\": \"develop\"\n}}\n"
        ),
    )
    .unwrap();
    std::fs::create_dir_all(root.join("CHANGELOG.md")).unwrap();
    std::fs::write(root.join("CHANGELOG.md/keep"), "").unwrap();
    let fixture = git_fixture(dir, root);
    git(fixture.path(), &["switch", "develop"]);
    git(
        fixture.path(),
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/owner/repo.git",
        ],
    );
    fixture
}

fn released_files(root: &Path) -> Vec<String> {
    git(root, &["show", "--format=", "--name-only", "HEAD"])
        .lines()
        .map(str::to_owned)
        .collect()
}

fn assert_released_v124(root: &Path, output: &Output) {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(git(root, &["tag", "--points-at", "HEAD"]), "v1.2.4");
    assert_eq!(git(root, &["log", "-1", "--format=%s"]), "🔖 v1.2.4");
    assert_eq!(git(root, &["status", "--porcelain"]), "");
}

const UNRELEASED_CHANGELOG: &str = "# CHANGELOG\n\n## 2026-10\n\n- **刻印を足した（2026-10-20/⏳）**: 本文。\n- **前の版で出した（2026-10-19/v1.2.3）**: 本文。\n";

#[test]
fn declared_prefix_names_the_release_commit_lightweight_tag_and_stamp() {
    let fixture = changelog_fixture(true, Some(UNRELEASED_CHANGELOG));
    let root = fixture.path();
    let manifest = root.join(".config/develop-tools.json");
    let mut config: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&manifest).unwrap()).unwrap();
    config["release"]["tagPrefix"] = serde_json::json!("release-");
    std::fs::write(&manifest, serde_json::to_string_pretty(&config).unwrap()).unwrap();
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "declare prefix"]);

    let output = release(root);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let released = git(root, &["rev-parse", "HEAD"]);
    assert_eq!(git(root, &["tag", "--points-at", "HEAD"]), "release-1.2.4");
    assert_eq!(git(root, &["cat-file", "-t", "release-1.2.4"]), "commit");
    assert_eq!(git(root, &["rev-parse", "main"]), released);
    assert_eq!(git(root, &["log", "-1", "--format=%s"]), "🔖 release-1.2.4");
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("を release-1.2.4 の版 commit 用に更新")
    );
    assert_eq!(
        std::fs::read_to_string(root.join("CHANGELOG.md")).unwrap(),
        UNRELEASED_CHANGELOG.replace(
            "/⏳",
            "/[release-1.2.4](https://github.com/owner/repo/releases/tag/release-1.2.4)"
        )
    );
    assert_eq!(released_files(root), ["CHANGELOG.md", "package.json"]);
    assert_eq!(git(root, &["status", "--porcelain"]), "");
}

#[test]
fn invalid_tag_prefix_preserves_version_files_and_refs() {
    let fixture = changelog_fixture(true, Some(UNRELEASED_CHANGELOG));
    let root = fixture.path();
    let manifest = root.join(".config/develop-tools.json");
    let mut config: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&manifest).unwrap()).unwrap();
    config["release"]["tagPrefix"] = serde_json::json!("release1");
    std::fs::write(&manifest, serde_json::to_string_pretty(&config).unwrap()).unwrap();
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "invalid declaration"]);
    let refs = git(root, &["show-ref"]);
    let package = std::fs::read(root.join("package.json")).unwrap();
    let changelog = std::fs::read(root.join("CHANGELOG.md")).unwrap();
    let output = release(root);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("release.tagPrefix"));
    assert_eq!(git(root, &["show-ref"]), refs);
    assert_eq!(std::fs::read(root.join("package.json")).unwrap(), package);
    assert_eq!(std::fs::read(root.join("CHANGELOG.md")).unwrap(), changelog);
    assert_eq!(git(root, &["status", "--porcelain"]), "");
}

#[test]
fn declared_repo_stamps_dated_unreleased_titles_in_the_version_commit() {
    let dir = changelog_fixture(true, Some(UNRELEASED_CHANGELOG));
    let root = dir.path();

    let output = release(root);
    assert_released_v124(root, &output);
    assert_eq!(
        std::fs::read_to_string(root.join("CHANGELOG.md")).unwrap(),
        UNRELEASED_CHANGELOG.replace(
            "/⏳",
            "/[v1.2.4](https://github.com/owner/repo/releases/tag/v1.2.4)"
        )
    );
    assert_eq!(released_files(root), ["CHANGELOG.md", "package.json"]);
}

#[test]
fn undeclared_repo_does_not_read_changelog_when_it_is_a_directory() {
    let dir = unreadable_changelog_fixture(false);
    let root = dir.path();

    let output = release(root);
    assert_released_v124(root, &output);
    assert_eq!(released_files(root), ["package.json"]);

    let declared = unreadable_changelog_fixture(true);
    let declared_root = declared.path();
    let head = git(declared_root, &["rev-parse", "HEAD"]);
    let output = release(declared_root);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{stderr}");
    assert!(stderr.contains("CHANGELOG.md"), "{stderr}");
    assert_eq!(git(declared_root, &["rev-parse", "HEAD"]), head);
    assert_eq!(git(declared_root, &["status", "--porcelain"]), "");
    assert!(git(declared_root, &["tag", "--list"]).is_empty());
}

#[test]
fn nested_body_heading_and_non_title_markers_are_not_stamped() {
    let untouched = [
        "## 2026-10 ⏳:",
        "  - **入れ子（2026-10-20/⏳）**: 本文。",
        "- **括弧の形（2026-10-20、未リリース）**: 本文。",
        "- **題の途中 ⏳ だけ**: 本文。",
        "- **閉じない太字 2026-10-20 ⏳:",
        "```md",
        "- **fence の中（2026-10-20/⏳）**: 本文。",
        "```",
        "~~~md",
        "- **tilde fence の中（2026-10-20/⏳）**: 本文。",
        "~~~",
    ];
    let stamped = [
        "- **題（2026-10-20/⏳）**: 本文の 2026-10-19 ⏳: は残す。",
        "- **次の題（2026-10-21/⏳）**: 本文。",
    ];
    let changelog = format!(
        "# CHANGELOG\n\n{}\n{}\n",
        untouched.join("\n"),
        stamped.join("\n")
    );
    let dir = changelog_fixture(true, Some(&changelog));
    let root = dir.path();

    let output = release(root);
    assert_released_v124(root, &output);
    let written = std::fs::read_to_string(root.join("CHANGELOG.md")).unwrap();
    let expected_stamped = [
        "- **題（2026-10-20/[v1.2.4](https://github.com/owner/repo/releases/tag/v1.2.4)）**: 本文の 2026-10-19 ⏳: は残す。",
        "- **次の題（2026-10-21/[v1.2.4](https://github.com/owner/repo/releases/tag/v1.2.4)）**: 本文。",
    ];
    assert_eq!(
        written,
        format!(
            "# CHANGELOG\n\n{}\n{}\n",
            untouched.join("\n"),
            expected_stamped.join("\n")
        )
    );
}

#[test]
fn declared_repo_without_unreleased_titles_releases_without_changelog() {
    let changelog = "# CHANGELOG\n\n## 2026-10\n\n- **前の版で出した（2026-10-19/v1.2.3）**: 本文。\n- **次の既刻印（2026-10-18/v1.2.2）**: 本文。\n";
    let dir = changelog_fixture(true, Some(changelog));
    let root = dir.path();

    let output = release(root);
    assert_released_v124(root, &output);
    assert_eq!(
        std::fs::read(root.join("CHANGELOG.md")).unwrap(),
        changelog.as_bytes()
    );
    assert_eq!(released_files(root), ["package.json"]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("✓ package.json を v1.2.4 の版 commit 用に更新"),
        "{stdout}"
    );
    assert!(!stdout.contains("CHANGELOG.md"), "{stdout}");
}

#[test]
fn declared_repo_without_changelog_refuses_before_writing() {
    let dir = changelog_fixture(true, None);
    let root = dir.path();
    let head = git(root, &["rev-parse", "HEAD"]);

    let output = release(root);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{stderr}");
    assert!(stderr.contains("CHANGELOG.md"), "{stderr}");
    assert_eq!(git(root, &["rev-parse", "HEAD"]), head);
    assert_eq!(git(root, &["status", "--porcelain"]), "");
    assert!(git(root, &["tag", "--list"]).is_empty());
}

// ---- release.notes の宣言がある repo の注釈付き tag（design §4・§5） ----

const NOTES_KEY_REF: &str = "op://test-vault/test-item/api-key";
const NOTES_ITEM: &str =
    "- **予定を一覧で選べるようにした（2026-10-20、未リリース）**: 利用者が予定を一覧から選べる。";

/// 前 tag v1.2.3 の後に CHANGELOG の月別の項目を 1 つ足した repo。`notes` は `release.notes` の JSON。
fn notes_fixture(notes: Option<&str>, item: Option<&str>) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("notes-repo");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        root.join("package.json"),
        "{\n  \"name\": \"notes-repo\",\n  \"version\": \"1.2.3\"\n}\n",
    )
    .unwrap();
    let notes = notes
        .map(|notes| format!(",\n    \"notes\": {notes}"))
        .unwrap_or_default();
    std::fs::create_dir_all(root.join(".config")).unwrap();
    std::fs::write(
        root.join(".config/develop-tools.json"),
        format!(
            "{{\n  \"release\": {{\n    \"versionFiles\": [{{\"path\":\"package.json\",\"kind\":\"package-json\"}}]{notes}\n  }},\n  \"integrationBranch\": \"develop\"\n}}\n"
        ),
    )
    .unwrap();
    std::fs::write(root.join("CHANGELOG.md"), "# CHANGELOG\n\n## 2026-10\n").unwrap();
    let fixture = git_fixture(dir, root);
    let root = fixture.path();
    git(
        root,
        &[
            "remote",
            "add",
            "origin",
            "git@github.com:example/notes-repo.git",
        ],
    );
    git(root, &["tag", "v1.2.3"]);
    git(root, &["switch", "-q", "develop"]);
    if let Some(item) = item {
        std::fs::write(
            root.join("CHANGELOG.md"),
            format!("# CHANGELOG\n\n## 2026-10\n\n{item}\n"),
        )
        .unwrap();
    } else {
        std::fs::write(root.join("feature"), "feature\n").unwrap();
    }
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "feature"]);
    fixture
}

const AI_PRIVATE: &str = r#"{"mode":"ai","fallback":"changelog-additions","audience":"private"}"#;

/// 呼ばれた回数を数え、決めた応答を返す。
struct CountingTransport {
    reply: Result<ApiResponse, TransportError>,
    calls: Cell<usize>,
    last_body: RefCell<Option<serde_json::Value>>,
}

impl CountingTransport {
    fn json(value: serde_json::Value) -> Self {
        let text = value.to_string();
        let body = serde_json::json!({
            "content": [{"type": "text", "text": text}],
            "usage": {"input_tokens": 10, "output_tokens": 3},
        });
        Self::with(Ok(ApiResponse {
            status: 200,
            request_id: Some("req_fixture".to_owned()),
            body: body.to_string(),
        }))
    }

    fn with(reply: Result<ApiResponse, TransportError>) -> Self {
        Self {
            reply,
            calls: Cell::new(0),
            last_body: RefCell::new(None),
        }
    }
}

impl Transport for CountingTransport {
    fn send(&self, request: &ApiRequest<'_>) -> Result<ApiResponse, TransportError> {
        self.calls.set(self.calls.get() + 1);
        assert_eq!(request.api_key.expose(), "test-api-key");
        *self.last_body.borrow_mut() = Some(request.body.clone());
        self.reply.clone()
    }
}

const FAKE_OP: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/fake-op-release-flow.sh"
);

/// 環境側の設定と台帳を置く一時の場所。
struct NotesEnv {
    temp: tempfile::TempDir,
}

impl NotesEnv {
    /// 設定の本文の `@LEDGER@` は、この環境の台帳の絶対 path に置き換える。
    fn new(settings: Option<&str>) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let env = Self { temp };
        if let Some(settings) = settings {
            let ledger = env.ledger().display().to_string();
            std::fs::write(env.settings(), settings.replace(LEDGER_MARK, &ledger)).unwrap();
        }
        env
    }

    fn settings(&self) -> std::path::PathBuf {
        self.temp.path().join("llm.json")
    }

    /// 設定の `usage_ledger` が指す台帳。runtime には置き場を渡さない。
    fn ledger(&self) -> std::path::PathBuf {
        self.temp.path().join("state/usage.jsonl")
    }

    fn ledger_rows(&self) -> Vec<serde_json::Value> {
        std::fs::read_to_string(self.ledger())
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn runtime<'a>(&self, transport: &'a dyn Transport) -> AiRuntime<'a> {
        AiRuntime {
            home: self.temp.path().join("home"),
            op_program: FAKE_OP.into(),
            op_service_account_token: Some("test-token".to_owned()),
            transport,
        }
    }
}

const LEDGER_MARK: &str = "@LEDGER@";

fn full_settings() -> String {
    format!(
        r#"{{"anthropic_api_key_ref":"{NOTES_KEY_REF}","forbidden_terms":["社内語"],"internal_names":["secret-repo"],"usage_ledger":"{LEDGER_MARK}"}}"#
    )
}

fn body_for(
    fixture: &Fixture,
    plan: NotesPlan,
    env: &NotesEnv,
    transport: &CountingTransport,
) -> ReleaseBody {
    let extract = extract_release(fixture.path(), "HEAD", "v1.2.4", None).unwrap();
    release_body(
        &extract,
        plan,
        false,
        &env.settings(),
        &env.runtime(transport),
    )
}

fn fallback_text(fixture: &Fixture) -> String {
    extract_release(fixture.path(), "HEAD", "v1.2.4", None)
        .unwrap()
        .render()
}

fn tag_contents(root: &Path, tag: &str) -> String {
    let out = develop_tools_core::git(root)
        .args(["tag", "-l", "--format=%(contents)", tag])
        .output()
        .unwrap();
    String::from_utf8(out.stdout).unwrap()
}

fn unix_seconds() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

fn success_log(root: &Path) -> std::path::PathBuf {
    // Fixture の主 checkout が Git 共通管理領域を持つ。
    root.join(".git/release-notes-success.jsonl")
}

#[test]
fn ai_notes_become_the_annotated_tag_body_after_exactly_one_request() {
    let fixture = notes_fixture(Some(AI_PRIVATE), Some(NOTES_ITEM));
    let env = NotesEnv::new(Some(&full_settings()));
    let transport = CountingTransport::json(serde_json::json!({
        "summary": "予定の選び方を改善しました。",
        "items": [{"text": "予定を一覧から選べるようになりました。", "sources": [1]}],
    }));

    let body = body_for(
        &fixture,
        NotesPlan::Ai {
            audience: Audience::Private,
        },
        &env,
        &transport,
    );

    assert_eq!(transport.calls.get(), 1);
    assert_eq!(
        body.source,
        BodySource::Ai {
            dictionary_missing: false
        }
    );
    let rows = env.ledger_rows();
    assert_eq!(rows.len(), 1, "設定の usage_ledger の台帳に 1 行: {rows:?}");
    assert_eq!(rows[0]["purpose"], "release-notes");
    assert!(
        body.text.starts_with("予定の選び方を改善しました。\n"),
        "{}",
        body.text
    );
    assert!(
        body.text
            .contains("- 予定を一覧から選べるようになりました。\n")
    );
    let root = fixture.path();
    let head = git(root, &["rev-parse", "HEAD"]);
    let log = success_log(root);
    assert!(!log.exists());
    let before = unix_seconds();
    assert_eq!(annotate_release_tag(root, "v1.2.4", &head, &body), Ok(None));
    assert_eq!(git(root, &["cat-file", "-t", "v1.2.4"]), "tag");
    let record = std::fs::read_to_string(&log).expect("AI tag の成功記録が必要");
    assert!(record.ends_with('\n'));
    assert_eq!(record.lines().count(), 1);
    let row: serde_json::Value = serde_json::from_str(&record).unwrap();
    let timestamp = row["timestamp_unix_seconds"].as_u64().unwrap();
    assert!((before..=unix_seconds()).contains(&timestamp));
    let tag_object_oid = git(root, &["rev-parse", "refs/tags/v1.2.4"]);
    assert_ne!(tag_object_oid, head);
    assert_eq!(
        row,
        serde_json::json!({
            "timestamp_unix_seconds": timestamp,
            "tag": "v1.2.4",
            "tag_object_oid": tag_object_oid,
        })
    );
    assert_eq!(git(root, &["rev-parse", "v1.2.4^{commit}"]), head);
    assert_eq!(
        tag_contents(root, "v1.2.4").trim_end(),
        body.text.trim_end()
    );
    assert!(!fallback_log(root).exists());
}

#[test]
fn ai_tag_in_a_linked_worktree_appends_to_the_common_success_log() {
    let fixture = notes_fixture(Some(AI_PRIVATE), Some(NOTES_ITEM));
    let root = fixture.path();
    let linked = fixture._temp.path().join("linked");
    let head = git(root, &["rev-parse", "HEAD"]);
    git(
        root,
        &[
            "worktree",
            "add",
            "--detach",
            linked.to_str().unwrap(),
            &head,
        ],
    );
    let log = success_log(root);
    let first = "{\"timestamp_unix_seconds\":1,\"tag\":\"v1.2.3\",\"tag_object_oid\":\"0000000000000000000000000000000000000001\"}\n";
    std::fs::write(&log, first).unwrap();
    let body = ReleaseBody {
        text: "検証済みの本文".to_owned(),
        source: BodySource::Ai {
            dictionary_missing: true,
        },
    };

    assert_eq!(
        annotate_release_tag(&linked, "v1.2.4", &head, &body),
        Ok(None)
    );

    let appended = std::fs::read_to_string(&log).unwrap();
    assert!(appended.starts_with(first));
    assert_eq!(appended.lines().count(), 2);
    let worktree_git_dir = git(&linked, &["rev-parse", "--absolute-git-dir"]);
    assert!(
        !Path::new(&worktree_git_dir)
            .join("release-notes-success.jsonl")
            .exists()
    );
}

#[test]
fn ai_tag_creation_failure_leaves_no_success_record() {
    let fixture = notes_fixture(Some(AI_PRIVATE), Some(NOTES_ITEM));
    let root = fixture.path();
    let head = git(root, &["rev-parse", "HEAD"]);
    let body = ReleaseBody {
        text: "検証済みの本文".to_owned(),
        source: BodySource::Ai {
            dictionary_missing: false,
        },
    };
    reject_tag_refs(root);

    assert!(annotate_release_tag(root, "v1.2.4", &head, &body).is_err());
    assert_eq!(git(root, &["tag", "-l", "v1.2.4"]), "");
    assert!(!success_log(root).exists());
}

#[test]
fn ai_tag_survives_a_success_recording_failure_with_a_warning() {
    let fixture = notes_fixture(Some(AI_PRIVATE), Some(NOTES_ITEM));
    let root = fixture.path();
    let head = git(root, &["rev-parse", "HEAD"]);
    let body = ReleaseBody {
        text: "検証済みの本文".to_owned(),
        source: BodySource::Ai {
            dictionary_missing: false,
        },
    };
    std::fs::create_dir(success_log(root)).unwrap();

    assert_eq!(
        annotate_release_tag(root, "v1.2.4", &head, &body),
        Ok(Some("release_notes_success_unrecorded"))
    );
    assert_eq!(git(root, &["cat-file", "-t", "refs/tags/v1.2.4"]), "tag");
    assert_eq!(tag_contents(root, "v1.2.4").trim_end(), body.text);
    assert!(success_log(root).is_dir());
}

/// 台帳の欄が無い古い設定では、費用の記録が残らないので送らずに fallback にする。
#[test]
fn settings_without_usage_ledger_fall_back_without_sending() {
    let fixture = notes_fixture(Some(AI_PRIVATE), Some(NOTES_ITEM));
    let env = NotesEnv::new(Some(
        &full_settings().replace(&format!(r#","usage_ledger":"{LEDGER_MARK}""#), ""),
    ));
    assert!(
        !std::fs::read_to_string(env.settings())
            .unwrap()
            .contains("usage_ledger")
    );
    let transport = CountingTransport::json(serde_json::json!({
        "summary": "s",
        "items": [{"text": "t", "sources": [1]}],
    }));

    let body = body_for(
        &fixture,
        NotesPlan::Ai {
            audience: Audience::Private,
        },
        &env,
        &transport,
    );

    assert_eq!(transport.calls.get(), 0);
    assert_eq!(
        body.source,
        BodySource::Fallback("usage_unrecorded".to_owned())
    );
    assert_eq!(body.text, fallback_text(&fixture));
    assert!(!env.ledger().exists());
}

/// API の失敗は再試行せず、送信 1 回で fallback の本文に戻る。
#[test]
fn a_failed_request_is_not_retried_and_falls_back() {
    for (reply, code) in [
        (
            Ok(ApiResponse {
                status: 529,
                request_id: Some("req_overloaded".to_owned()),
                body: "{}".to_owned(),
            }),
            "api_failed",
        ),
        (
            Err(TransportError {
                kind: FailureKind::Timeout,
                request_id: None,
            }),
            "api_timeout",
        ),
    ] {
        let fixture = notes_fixture(Some(AI_PRIVATE), Some(NOTES_ITEM));
        let env = NotesEnv::new(Some(&full_settings()));
        let transport = CountingTransport::with(reply);

        let body = body_for(
            &fixture,
            NotesPlan::Ai {
                audience: Audience::Private,
            },
            &env,
            &transport,
        );

        assert_eq!(transport.calls.get(), 1, "{code}");
        assert_eq!(body.source, BodySource::Fallback(code.to_owned()));
        assert_eq!(body.text, fallback_text(&fixture));
    }
}

/// release 側で決める理由 code。推論の前に止まるものは送らない。
#[test]
fn each_release_side_reason_falls_back_with_its_code() {
    let no_dictionary = format!(r#"{{"anthropic_api_key_ref":"{NOTES_KEY_REF}"}}"#);
    let reply = serde_json::json!({
        "summary": "改善しました。",
        "items": [{"text": "予定を選べます。", "sources": [1]}],
    });
    let cases: [(Option<&str>, Audience, &str); 4] = [
        (None, Audience::Private, "key_missing"),
        (None, Audience::Public, "dictionary_missing"),
        (Some("{"), Audience::Private, "config_invalid"),
        (Some(&no_dictionary), Audience::Public, "dictionary_missing"),
    ];
    for (settings, audience, code) in cases {
        let fixture = notes_fixture(Some(AI_PRIVATE), Some(NOTES_ITEM));
        let env = NotesEnv::new(settings);
        let transport = CountingTransport::json(reply.clone());

        let body = body_for(&fixture, NotesPlan::Ai { audience }, &env, &transport);

        assert_eq!(
            body.source,
            BodySource::Fallback(code.to_owned()),
            "{settings:?}"
        );
        assert_eq!(transport.calls.get(), 0, "{code}");
        assert_eq!(body.text, fallback_text(&fixture));
    }
}

#[test]
fn an_output_that_fails_the_check_falls_back_with_its_location() {
    let fixture = notes_fixture(Some(AI_PRIVATE), Some(NOTES_ITEM));
    let env = NotesEnv::new(Some(&full_settings()));
    let transport = CountingTransport::json(serde_json::json!({
        "summary": "改善しました。",
        "items": [{"text": "詳しくは https://example.com を見てください。", "sources": [1]}],
    }));

    let body = body_for(
        &fixture,
        NotesPlan::Ai {
            audience: Audience::Private,
        },
        &env,
        &transport,
    );

    assert_eq!(transport.calls.get(), 1);
    assert_eq!(
        body.source,
        BodySource::Fallback("output_rejected:items.0.text.url".to_owned())
    );
    assert_eq!(body.text, fallback_text(&fixture));
}

/// 抽出が 0 件なら推論しない。
#[test]
fn no_changelog_items_skip_the_request() {
    let fixture = notes_fixture(Some(AI_PRIVATE), None);
    let env = NotesEnv::new(Some(&full_settings()));
    let transport = CountingTransport::json(serde_json::json!({}));

    let body = body_for(
        &fixture,
        NotesPlan::Ai {
            audience: Audience::Private,
        },
        &env,
        &transport,
    );

    assert_eq!(transport.calls.get(), 0);
    assert_eq!(
        body.source,
        BodySource::Fallback("input_rejected".to_owned())
    );
}

/// 本番の `release` を空の HOME で走らせる（環境側の設定が無いので API には届かない）。
fn release_with(root: &Path, args: &[&str]) -> (Output, tempfile::TempDir) {
    let home = tempfile::tempdir().unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_release"));
    develop_tools_core::strip_git_env(&mut command);
    let output = command
        .args(args)
        .current_dir(root)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("HOME", home.path())
        .env_remove("OP_SERVICE_ACCOUNT_TOKEN")
        .output()
        .unwrap();
    (output, home)
}

fn assert_annotated_v124(root: &Path, output: &Output) -> String {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let released = git(root, &["rev-parse", "develop"]);
    assert_eq!(git(root, &["rev-parse", "main"]), released);
    assert_eq!(git(root, &["cat-file", "-t", "v1.2.4"]), "tag");
    assert_eq!(git(root, &["rev-parse", "v1.2.4^{commit}"]), released);
    tag_contents(root, "v1.2.4")
}

#[test]
fn no_ai_release_annotates_the_tag_with_the_fallback_body() {
    let fixture = notes_fixture(Some(AI_PRIVATE), Some(NOTES_ITEM));
    let root = fixture.path();

    let (output, home) = release_with(root, &["patch", "--no-ai"]);

    let contents = assert_annotated_v124(root, &output);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("本文: --no-ai"), "{stdout}");
    assert!(
        contents.contains("予定を一覧で選べるようにした"),
        "{contents}"
    );
    assert!(
        contents.contains(
            "[v1.2.3...v1.2.4](https://github.com/example/notes-repo/compare/v1.2.3...v1.2.4)"
        ),
        "{contents}"
    );
    assert!(stdout.contains(contents.trim_end()), "{stdout}");
    assert!(!home.path().join(".local").exists());
}

#[test]
fn annotated_release_reports_the_body_and_how_to_recreate_the_tag_when_tagging_fails() {
    let fixture = notes_fixture(Some(AI_PRIVATE), Some(NOTES_ITEM));
    let root = fixture.path();
    let old_main = git(root, &["rev-parse", "main"]);
    reject_tag_refs(root);

    let (output, _home) = release_with(root, &["patch", "--no-ai"]);

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{stderr}");
    let released = git(root, &["rev-parse", "develop"]);
    assert_eq!(git(root, &["rev-parse", "main"]), released, "{stderr}");
    assert_eq!(git(root, &["tag", "-l", "v1.2.4"]), "");
    assert!(stderr.contains(&old_main), "{stderr}");
    assert!(
        stderr.contains("git tag -a --cleanup=verbatim -F"),
        "{stderr}"
    );
    assert!(stderr.contains(&format!("v1.2.4 {released}")), "{stderr}");
    assert!(stderr.contains("予定を一覧で選べるようにした"), "{stderr}");
}

/// 設定の無い環境の AI の宣言は fallback の本文で注釈付き tag を作り、Release を止めない。
#[test]
fn ai_release_without_settings_annotates_with_the_fallback_and_its_reason() {
    let fixture = notes_fixture(Some(AI_PRIVATE), Some(NOTES_ITEM));
    let root = fixture.path();

    let (output, _home) = release_with(root, &["patch"]);

    let contents = assert_annotated_v124(root, &output);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("本文: fallback（key_missing）"), "{stdout}");
    assert!(stdout.contains("llm.json"), "{stdout}");
    let rows = fallback_rows(root);
    assert_eq!(rows.len(), 1);
    assert_fallback_row(&rows[0], "key_missing");
    assert!(!success_log(root).exists());
    assert!(
        contents.contains("予定を一覧で選べるようにした"),
        "{contents}"
    );
}

fn fallback_log(root: &Path) -> std::path::PathBuf {
    std::path::PathBuf::from(git(
        root,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    ))
    .join("release-notes-fallback.jsonl")
}

fn fallback_rows(root: &Path) -> Vec<serde_json::Value> {
    std::fs::read_to_string(fallback_log(root))
        .expect("fallback の理由を後から読める")
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn assert_fallback_row(row: &serde_json::Value, code: &str) {
    assert_eq!(row.as_object().unwrap().len(), 3, "本文・秘密を残さない");
    assert_eq!(row["tag"], "v1.2.4");
    assert_eq!(row["reason_code"], code);
    let timestamp = row["timestamp_unix_seconds"].as_u64().unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    assert!((1_700_000_000..=now).contains(&timestamp), "{row}");
}

fn prepared_body(
    root: &Path,
    no_ai: bool,
    env: &NotesEnv,
    transport: &CountingTransport,
) -> ReleaseBody {
    let declared = develop_release::release_notes::declared_notes(root)
        .unwrap()
        .unwrap();
    prepare_notes(root, declared, "v1.2.4")
        .unwrap()
        .body(
            root,
            "HEAD",
            no_ai,
            &env.settings(),
            &env.runtime(transport),
        )
        .unwrap()
}

/// 保存呼出しを外すと落ちる。推論前と検査拒否後を同じログへ追記し、usage は送信分だけ。
#[test]
fn fallback_log_appends_pre_request_and_output_check_reasons_without_content() {
    let fixture = notes_fixture(Some(AI_PRIVATE), Some(NOTES_ITEM));
    let root = fixture.path();
    let missing = NotesEnv::new(None);
    let env = NotesEnv::new(Some(&full_settings()));
    let transport = CountingTransport::json(serde_json::json!({
        "summary": "応答本文は保存しない",
        "items": [{"text": "https://private.example/secret", "sources": [1]}],
    }));

    let first = prepared_body(root, false, &missing, &transport);
    assert_eq!(first.source, BodySource::Fallback("key_missing".to_owned()));
    assert!(!missing.ledger().exists());
    let second = prepared_body(root, false, &env, &transport);
    assert_eq!(
        second.source,
        BodySource::Fallback("output_rejected:items.0.text.url".to_owned())
    );
    assert_eq!(second.text, first.text);
    assert_eq!(env.ledger_rows().len(), 1);
    let rows = fallback_rows(root);
    assert_eq!(rows.len(), 2);
    assert_fallback_row(&rows[0], "key_missing");
    assert_fallback_row(&rows[1], "output_rejected:items.0.text.url");
    assert_eq!(git(root, &["status", "--porcelain"]), "");
}

#[test]
fn fallback_log_uses_the_common_git_directory_from_a_linked_worktree() {
    let fixture = notes_fixture(Some(AI_PRIVATE), Some(NOTES_ITEM));
    let root = fixture.path();
    let linked = fixture._temp.path().join("linked");
    git(
        root,
        &[
            "worktree",
            "add",
            "--detach",
            linked.to_str().unwrap(),
            "HEAD",
        ],
    );
    let env = NotesEnv::new(None);
    let transport = CountingTransport::json(serde_json::json!({}));

    let body = prepared_body(&linked, false, &env, &transport);

    assert_eq!(body.source, BodySource::Fallback("key_missing".to_owned()));
    assert_fallback_row(&fallback_rows(root)[0], "key_missing");
    assert_eq!(fallback_log(&linked), fallback_log(root));
    let private_git = git(&linked, &["rev-parse", "--absolute-git-dir"]);
    assert!(
        !Path::new(&private_git)
            .join("release-notes-fallback.jsonl")
            .exists()
    );
    git(root, &["worktree", "remove", linked.to_str().unwrap()]);
    assert_fallback_row(&fallback_rows(root)[0], "key_missing");
}

#[test]
fn fallback_log_failure_warns_without_stopping_release_or_exposing_details() {
    let fixture = notes_fixture(Some(AI_PRIVATE), Some(NOTES_ITEM));
    let root = fixture.path();
    std::fs::create_dir(fallback_log(root)).unwrap();

    let (output, _home) = release_with(root, &["patch"]);

    assert_annotated_v124(root, &output);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("fallback_reason_unrecorded"), "{stderr}");
    assert!(!stderr.contains(root.to_str().unwrap()), "{stderr}");
    assert!(!stderr.contains("Is a directory"), "{stderr}");
    assert!(fallback_log(root).is_dir());
}

fn fixed_notes(fixture: &Fixture) -> FixedNotes {
    let end = git(fixture.path(), &["rev-parse", "HEAD"]);
    FixedNotes::resolve(fixture.path(), "v1.2.3", &end, "v1.2.4", None).unwrap()
}

fn render_json_field<'a>(
    rendered: &'a develop_release::release_notes::RenderedNotes,
    field: &str,
) -> &'a serde_json::Value {
    &rendered.diagnostic[field]
}

/// 固定 OID の render は検証済み本文と終端診断を返し、AI 成功時も推論を 1 回だけ行う。
#[test]
fn fixed_render_ai_success_returns_body_and_terminal_diagnostic() {
    let fixture = notes_fixture(Some(AI_PRIVATE), Some(NOTES_ITEM));
    let fixed = fixed_notes(&fixture);
    let env = NotesEnv::new(Some(&full_settings()));
    let transport = CountingTransport::json(serde_json::json!({
        "summary": "予定の選び方を改善しました。",
        "items": [{"text": "予定を一覧から選べるようになりました。", "sources": [1]}],
    }));

    let rendered = fixed
        .render(false, &env.settings(), &env.runtime(&transport))
        .unwrap();

    assert_eq!(transport.calls.get(), 1);
    assert_eq!(
        rendered.body.source,
        BodySource::Ai {
            dictionary_missing: false
        }
    );
    assert!(
        rendered
            .body
            .text
            .contains("予定を一覧から選べるようになりました。")
    );
    assert_eq!(render_json_field(&rendered, "source"), "ai");
    assert!(rendered.diagnostic["reason_code"].is_null());
    assert_eq!(env.ledger_rows().len(), 1);
    assert_eq!(git(fixture.path(), &["tag", "-l", "v1.2.4"]), "");
    assert!(!success_log(fixture.path()).exists());
}

/// JSON の形が正しくても入力番号を越える sources は拒否し、推論は 1 回だけにする。
#[test]
fn fixed_render_rejects_out_of_range_sources_after_one_request() {
    let fixture = notes_fixture(Some(AI_PRIVATE), Some(NOTES_ITEM));
    let fixed = fixed_notes(&fixture);
    let env = NotesEnv::new(Some(&full_settings()));
    let transport = CountingTransport::json(serde_json::json!({
        "summary": "改善しました。",
        "items": [{"text": "予定を選べます。", "sources": [2]}],
    }));

    let rendered = fixed
        .render(false, &env.settings(), &env.runtime(&transport))
        .unwrap();

    assert_eq!(transport.calls.get(), 1);
    assert_eq!(
        rendered.body.source,
        BodySource::Fallback("output_rejected:items.0.sources.out_of_range".to_owned())
    );
    assert_eq!(
        render_json_field(&rendered, "reason_code"),
        "output_rejected:items.0.sources.out_of_range"
    );
    assert_eq!(fallback_rows(fixture.path()).len(), 1);
    assert_fallback_row(
        &fallback_rows(fixture.path())[0],
        "output_rejected:items.0.sources.out_of_range",
    );
}

/// usage 台帳への保存に失敗した送信は AI 本文を採用せず、理由を fallback として記録する。
#[test]
fn fixed_render_usage_recording_failure_falls_back_after_one_request() {
    let fixture = notes_fixture(Some(AI_PRIVATE), Some(NOTES_ITEM));
    let fixed = fixed_notes(&fixture);
    let env = NotesEnv::new(Some(&full_settings()));
    std::fs::create_dir_all(env.ledger().parent().unwrap()).unwrap();
    std::fs::create_dir(env.ledger()).unwrap();
    let transport = CountingTransport::json(serde_json::json!({
        "summary": "改善しました。",
        "items": [{"text": "予定を選べます。", "sources": [1]}],
    }));

    let rendered = fixed
        .render(false, &env.settings(), &env.runtime(&transport))
        .unwrap();

    assert_eq!(transport.calls.get(), 1);
    assert_eq!(
        rendered.body.source,
        BodySource::Fallback("usage_unrecorded".to_owned())
    );
    assert_eq!(
        render_json_field(&rendered, "reason_code"),
        "usage_unrecorded"
    );
    assert_fallback_row(&fallback_rows(fixture.path())[0], "usage_unrecorded");
}

/// private の辞書欠落は送信を止めず、AI 成功診断にだけ dictionary_missing を残す。
#[test]
fn fixed_render_private_dictionary_missing_keeps_ai_success() {
    let fixture = notes_fixture(Some(AI_PRIVATE), Some(NOTES_ITEM));
    let fixed = fixed_notes(&fixture);
    let env = NotesEnv::new(Some(&format!(
        r#"{{"anthropic_api_key_ref":"{NOTES_KEY_REF}","usage_ledger":"{LEDGER_MARK}"}}"#
    )));
    let transport = CountingTransport::json(serde_json::json!({
        "summary": "改善しました。",
        "items": [{"text": "予定を選べます。", "sources": [1]}],
    }));

    let rendered = fixed
        .render(false, &env.settings(), &env.runtime(&transport))
        .unwrap();

    assert_eq!(transport.calls.get(), 1);
    assert_eq!(
        rendered.body.source,
        BodySource::Ai {
            dictionary_missing: true
        }
    );
    assert_eq!(render_json_field(&rendered, "source"), "ai");
    assert_eq!(render_json_field(&rendered, "dictionary_missing"), true);
    assert!(rendered.diagnostic["reason_code"].is_null());
}

/// purpose の入力上限を越える本文は推論せず input_rejected fallback にする。
#[test]
fn fixed_render_rejects_input_over_limit_without_sending() {
    let limit = island_llm::purpose::find("release-notes")
        .unwrap()
        .max_input_bytes;
    let item = format!("- **巨大な項目**: {}", "x".repeat(limit + 1));
    let fixture = notes_fixture(Some(AI_PRIVATE), Some(&item));
    let fixed = fixed_notes(&fixture);
    let env = NotesEnv::new(Some(&full_settings()));
    let transport = CountingTransport::json(serde_json::json!({}));

    let rendered = fixed
        .render(false, &env.settings(), &env.runtime(&transport))
        .unwrap();

    assert_eq!(transport.calls.get(), 0);
    assert_eq!(
        rendered.body.source,
        BodySource::Fallback("input_rejected".to_owned())
    );
    assert_eq!(
        render_json_field(&rendered, "reason_code"),
        "input_rejected"
    );
    assert_fallback_row(&fallback_rows(fixture.path())[0], "input_rejected");
}

/// key・usage・public 辞書の欠落は送信せず、固定 fallback と理由を記録する。
#[test]
fn fixed_render_pre_request_failures_do_not_send_and_report_reason() {
    let cases = [
        (None, "key_missing"),
        (
            Some("{\"anthropic_api_key_ref\":\"op://test-vault/test-item/api-key\"}"),
            "usage_unrecorded",
        ),
    ];
    for (settings, reason) in cases {
        let fixture = notes_fixture(Some(AI_PRIVATE), Some(NOTES_ITEM));
        let fixed = fixed_notes(&fixture);
        let env = NotesEnv::new(settings);
        let transport = CountingTransport::json(serde_json::json!({}));
        let rendered = fixed
            .render(false, &env.settings(), &env.runtime(&transport))
            .unwrap();

        assert_eq!(transport.calls.get(), 0, "{reason}");
        assert_eq!(
            rendered.body.source,
            BodySource::Fallback(reason.to_owned())
        );
        assert_eq!(render_json_field(&rendered, "source"), "fallback");
        assert_eq!(render_json_field(&rendered, "reason_code"), reason);
        assert_eq!(rendered.body.text, fallback_text(&fixture));
    }

    let fixture = notes_fixture(
        Some(r#"{"mode":"ai","fallback":"changelog-additions","audience":"public"}"#),
        Some(NOTES_ITEM),
    );
    let fixed = fixed_notes(&fixture);
    let env = NotesEnv::new(Some(&format!(
        r#"{{"anthropic_api_key_ref":"{NOTES_KEY_REF}","usage_ledger":"{LEDGER_MARK}"}}"#
    )));
    let transport = CountingTransport::json(serde_json::json!({}));
    let rendered = fixed
        .render(false, &env.settings(), &env.runtime(&transport))
        .unwrap();
    assert_eq!(transport.calls.get(), 0);
    assert_eq!(
        rendered.body.source,
        BodySource::Fallback("dictionary_missing".to_owned())
    );
    assert_eq!(
        render_json_field(&rendered, "reason_code"),
        "dictionary_missing"
    );
}

/// API timeout と出力拒否は各々 1 回送信して fallback し、推論の再試行をしない。
#[test]
fn fixed_render_api_failures_send_once_and_fall_back() {
    let cases = [
        (
            Err(TransportError { kind: FailureKind::Timeout, request_id: None }),
            "api_timeout",
        ),
        (
            Ok(ApiResponse { status: 200, request_id: Some("req_rejected".to_owned()), body: serde_json::json!({"content":[{"type":"text","text":"not-json"}],"usage":{"input_tokens":1,"output_tokens":1}}).to_string() }),
            "response_rejected",
        ),
    ];
    for (reply, reason) in cases {
        let fixture = notes_fixture(Some(AI_PRIVATE), Some(NOTES_ITEM));
        let fixed = fixed_notes(&fixture);
        let env = NotesEnv::new(Some(&full_settings()));
        let transport = CountingTransport::with(reply);
        let rendered = fixed
            .render(false, &env.settings(), &env.runtime(&transport))
            .unwrap();

        assert_eq!(transport.calls.get(), 1, "{reason}");
        assert!(matches!(rendered.body.source, BodySource::Fallback(_)));
        assert_eq!(render_json_field(&rendered, "source"), "fallback");
        assert_eq!(render_json_field(&rendered, "reason_code"), reason);
    }
}

/// --no-ai は API/op を呼ばず、fallback 本文と no_ai の診断だけを返す。
#[test]
fn fixed_render_no_ai_skips_inference() {
    let fixture = notes_fixture(Some(AI_PRIVATE), Some(NOTES_ITEM));
    let fixed = fixed_notes(&fixture);
    let env = NotesEnv::new(Some(&full_settings()));
    let transport = CountingTransport::json(serde_json::json!({}));

    let mut runtime = env.runtime(&transport);
    runtime.op_program = std::path::PathBuf::from("/path/that/does/not/exist");
    let rendered = fixed.render(true, &env.settings(), &runtime).unwrap();

    assert_eq!(transport.calls.get(), 0);
    assert_eq!(rendered.body.source, BodySource::NoAi);
    assert_eq!(render_json_field(&rendered, "source"), "no_ai");
    assert!(rendered.diagnostic["reason_code"].is_null());
    assert!(!fallback_log(fixture.path()).exists());
}

/// fallback 理由の保存に失敗しても本文は返し、診断だけへ警告を載せる。
#[test]
fn fixed_render_records_fallback_reason_warning_without_exposing_error() {
    let fixture = notes_fixture(Some(AI_PRIVATE), Some(NOTES_ITEM));
    let fixed = fixed_notes(&fixture);
    std::fs::create_dir(fallback_log(fixture.path())).unwrap();
    let env = NotesEnv::new(None);
    let transport = CountingTransport::json(serde_json::json!({}));

    let rendered = fixed
        .render(false, &env.settings(), &env.runtime(&transport))
        .unwrap();

    assert_eq!(transport.calls.get(), 0);
    assert_eq!(
        rendered.body.source,
        BodySource::Fallback("key_missing".to_owned())
    );
    assert_eq!(
        render_json_field(&rendered, "recording_warning"),
        "fallback_reason_unrecorded"
    );
    assert!(rendered.body.text.contains("v1.2.3...v1.2.4"));
}

#[test]
fn non_fallback_bodies_do_not_append_a_fallback_log() {
    for (notes, no_ai, source) in [
        (
            AI_PRIVATE,
            false,
            BodySource::Ai {
                dictionary_missing: false,
            },
        ),
        (AI_PRIVATE, true, BodySource::NoAi),
        (
            r#"{"mode":"changelog-additions"}"#,
            false,
            BodySource::Changelog,
        ),
    ] {
        let fixture = notes_fixture(Some(notes), Some(NOTES_ITEM));
        let env = NotesEnv::new(Some(&full_settings()));
        let transport = CountingTransport::json(serde_json::json!({
            "summary": "予定を選べます。",
            "items": [{"text": "予定を一覧から選べます。", "sources": [1]}],
        }));
        let body = prepared_body(fixture.path(), no_ai, &env, &transport);
        assert_eq!(body.source, source);
        assert!(!fallback_log(fixture.path()).exists());
    }
}

#[test]
fn changelog_mode_release_annotates_without_inference() {
    let fixture = notes_fixture(Some(r#"{"mode":"changelog-additions"}"#), Some(NOTES_ITEM));
    let root = fixture.path();

    let (output, _home) = release_with(root, &["patch"]);

    let contents = assert_annotated_v124(root, &output);
    assert!(
        contents.contains("予定を一覧で選べるようにした"),
        "{contents}"
    );
}

#[test]
fn declared_prefix_uses_the_existing_annotated_release_branch() {
    let fixture = notes_fixture(Some(r#"{"mode":"changelog-additions"}"#), Some(NOTES_ITEM));
    let root = fixture.path();
    let manifest = root.join(".config/develop-tools.json");
    let mut config: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&manifest).unwrap()).unwrap();
    config["release"]["tagPrefix"] = serde_json::json!("release-");
    std::fs::write(&manifest, serde_json::to_string_pretty(&config).unwrap()).unwrap();
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "declare prefix"]);
    let (output, _home) = release_with(root, &["patch"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(git(root, &["cat-file", "-t", "release-1.2.4"]), "tag");
    assert_eq!(
        git(root, &["rev-parse", "release-1.2.4^{commit}"]),
        git(root, &["rev-parse", "main"])
    );
    let body = tag_contents(root, "release-1.2.4");
    assert!(body.contains("予定を一覧で選べるようにした"), "{body}");
    assert!(body.contains("v1.2.3...release-1.2.4"), "{body}");
    assert_eq!(git(root, &["status", "--porcelain"]), "");
}

/// 宣言の無い repo は今どおり軽量 tag。
#[test]
fn undeclared_release_keeps_a_lightweight_tag() {
    let fixture = notes_fixture(None, Some(NOTES_ITEM));
    let root = fixture.path();

    let (output, _home) = release_with(root, &["patch"]);

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(git(root, &["cat-file", "-t", "v1.2.4"]), "commit");
    assert!(!String::from_utf8_lossy(&output.stdout).contains("本文:"));
}

/// 知らない引数は書く前に止める。
#[test]
fn unsupported_arguments_refuse_before_writing() {
    let fixture = notes_fixture(Some(AI_PRIVATE), Some(NOTES_ITEM));
    let root = fixture.path();
    let head = git(root, &["rev-parse", "HEAD"]);
    let (output, _home) = release_with(root, &["patch", "--ai"]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success());
    assert!(stderr.contains("--ai"), "{stderr}");
    assert_eq!(git(root, &["rev-parse", "HEAD"]), head);
    assert_eq!(git(root, &["status", "--porcelain"]), "");
    assert_eq!(git(root, &["tag", "--list"]), "v1.2.3");
}

#[test]
fn declared_first_release_without_a_dated_section_refuses_before_writing() {
    let fixture = notes_fixture(Some(AI_PRIVATE), Some(NOTES_ITEM));
    let root = fixture.path();
    git(root, &["tag", "-d", "v1.2.3"]);
    let head = git(root, &["rev-parse", "HEAD"]);

    let (output, _home) = release_with(root, &["patch", "--no-ai"]);

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("release.notes の changelog-section を作れません（section_missing:"),
        "{stderr}"
    );
    assert_eq!(git(root, &["rev-parse", "HEAD"]), head);
    assert_eq!(git(root, &["status", "--porcelain"]), "");
    assert!(git(root, &["tag", "--list"]).is_empty());
}

/// private は辞書が無くても推論し、本文の出どころに dictionary_missing を残す。
#[test]
fn private_notes_without_a_dictionary_still_use_ai_and_say_so() {
    let fixture = notes_fixture(Some(AI_PRIVATE), Some(NOTES_ITEM));
    let env = NotesEnv::new(Some(&format!(
        r#"{{"anthropic_api_key_ref":"{NOTES_KEY_REF}","usage_ledger":"{LEDGER_MARK}"}}"#
    )));
    let transport = CountingTransport::json(serde_json::json!({
        "summary": "改善しました。",
        "items": [{"text": "予定を選べます。", "sources": [1]}],
    }));

    let body = body_for(
        &fixture,
        NotesPlan::Ai {
            audience: Audience::Private,
        },
        &env,
        &transport,
    );

    assert_eq!(transport.calls.get(), 1);
    assert_eq!(
        body.source,
        BodySource::Ai {
            dictionary_missing: true
        }
    );
    assert_eq!(body.source.to_string(), "AI の要約（dictionary_missing）");
}

// ---- 版の節の抽出（design §10） ----

const SECTION_MODE: &str = r#"{"mode":"changelog-section"}"#;
const AI_SECTION_PUBLIC: &str =
    r#"{"mode":"ai","fallback":"changelog-section","audience":"public"}"#;

/// example-repo の形の版の節。1.2.4 の節は要約の段落と 2 つの箇条。
const SECTION_CHANGELOG: &str = "# Changelog

## Unreleased

## 1.2.4 (2026-10-21)

Lineup lists schedules.

- Feature: **Schedule list** lets people pick a schedule from a list.
- Fix: **Doctor** reports a starting daemon separately.

## 1.2.3 (2026-10-19)

- Feature: **Older** shipped before.
";

/// notes_fixture の後に CHANGELOG を版の節の形で commit した repo。
fn section_fixture(notes: &str, changelog: &str) -> Fixture {
    let fixture = notes_fixture(Some(notes), None);
    let root = fixture.path();
    std::fs::write(root.join("CHANGELOG.md"), changelog).unwrap();
    git(root, &["add", "CHANGELOG.md"]);
    git(root, &["commit", "-qm", "changelog"]);
    fixture
}

fn english_stamp_fixture(changelog: &str, source: &str) -> Fixture {
    let fixture = section_fixture(
        &format!(r#"{{"mode":"{source}","language":"en"}}"#),
        changelog,
    );
    let root = fixture.path();
    let path = root.join(".config/develop-tools.json");
    let mut manifest: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    manifest["release"]["changelogStamp"] = true.into();
    std::fs::write(path, serde_json::to_string_pretty(&manifest).unwrap()).unwrap();
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "declare English stamps"]);
    fixture
}

const PUBLIC_PENDING: &str = "### Added

- Ship the first feature.
  Keep [the guide](https://example.com/guide).

### Fixed

- Preserve item order.
";
const PUBLIC_PREVIOUS: &str = "## [1.2.3] - 2026-10-19

### Added

- Previous release only.
";

fn public_changelog_fixture(notes: &str, changelog: &str) -> Fixture {
    let fixture = section_fixture(notes, changelog);
    let root = fixture.path();
    let path = root.join(".config/develop-tools.json");
    let mut manifest: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    manifest["release"]["changelogStamp"] = true.into();
    manifest["release"]["changelogFormat"] = "keep-a-changelog".into();
    std::fs::write(path, serde_json::to_string_pretty(&manifest).unwrap()).unwrap();
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "declare public changelog format"]);
    fixture
}

#[test]
fn public_changelog_release_stamps_and_fixed_notes_match_tag() {
    let before = format!(
        "# Changelog

## [Unreleased]

{PUBLIC_PENDING}
{PUBLIC_PREVIOUS}"
    );
    for mode in ["changelog-additions", "changelog-section"] {
        let fixture =
            public_changelog_fixture(&format!(r#"{{"mode":"{mode}","language":"en"}}"#), &before);
        let root = fixture.path();
        let preview = fixed_notes(&fixture).extract().unwrap().render();
        let (output, _) = release_with(root, &["patch", "--no-ai"]);
        let body = assert_annotated_v124(root, &output);
        let after = std::fs::read_to_string(root.join("CHANGELOG.md")).unwrap();
        let prefix = "# Changelog

## [Unreleased]

## [1.2.4] - ";
        let after_heading = after.strip_prefix(prefix).expect(&after);
        let (date, after_heading) = after_heading.split_once('\n').unwrap();
        assert!(
            develop_tools_core::changelog_title::valid_date(date),
            "{date}"
        );
        assert_eq!(
            after_heading,
            format!(
                "
{PUBLIC_PENDING}
{PUBLIC_PREVIOUS}"
            )
        );
        assert!(body.contains(PUBLIC_PENDING.trim_end()), "{body}");
        assert!(!body.contains("Previous release only"), "{body}");
        let fixed = fixed_notes(&fixture).extract().unwrap().render();
        assert_eq!(fixed, preview);
        let tagged = develop_release::release_notes::release_notes(root, "v1.2.4", None).unwrap();
        assert_eq!(fixed, tagged);
        assert_eq!(tagged.trim_end(), body.trim_end());
    }
}

#[test]
fn public_changelog_first_release_uses_pending_without_a_diff_base() {
    let fixture = public_changelog_fixture(
        r#"{"mode":"ai","fallback":"changelog-section","language":"en","audience":"public"}"#,
        &format!(
            "# Changelog

## [Unreleased]

{PUBLIC_PENDING}"
        ),
    );
    let root = fixture.path();
    git(root, &["tag", "-d", "v1.2.3"]);
    let head = git(root, &["rev-parse", "HEAD"]);
    let (rejected, _) = release_with(root, &["patch", "--no-ai", "--first-release-base", &head]);
    assert!(!rejected.status.success());
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("first_release_base_invalid"));
    assert_eq!(git(root, &["rev-parse", "HEAD"]), head);
    assert_eq!(git(root, &["status", "--porcelain"]), "");
    assert!(git(root, &["tag", "--list"]).is_empty());
    let (output, _) = release_with(root, &["patch", "--no-ai"]);
    let body = assert_annotated_v124(root, &output);
    assert_eq!(body.trim_end(), PUBLIC_PENDING.trim_end());
    let tagged = develop_release::release_notes::release_notes(root, "v1.2.4", None).unwrap();
    assert_eq!(tagged.trim_end(), body.trim_end());
}

#[test]
fn public_changelog_ai_falls_back_to_the_same_sections_as_no_ai() {
    let before = format!("# Changelog\n\n## [Unreleased]\n\n{PUBLIC_PENDING}\n{PUBLIC_PREVIOUS}");
    for fallback in ["changelog-additions", "changelog-section"] {
        let fixture = public_changelog_fixture(
            &format!(
                r#"{{"mode":"ai","fallback":"{fallback}","language":"en","audience":"public"}}"#
            ),
            &before,
        );
        let fixed = fixed_notes(&fixture);
        let env = NotesEnv::new(Some(&full_settings()));
        let transport = CountingTransport::json(serde_json::json!({
            "summary": "Ship the feature.",
            "items": [{"text": "Preserve item order.", "sources": [3]}],
        }));

        let no_ai = fixed
            .render(true, &env.settings(), &env.runtime(&transport))
            .unwrap();
        assert_eq!(no_ai.body.source, BodySource::NoAi);
        assert_eq!(transport.calls.get(), 0);

        let fallback = fixed
            .render(false, &env.settings(), &env.runtime(&transport))
            .unwrap();
        assert_eq!(transport.calls.get(), 1);
        assert_eq!(
            fallback.body.source,
            BodySource::Fallback("output_rejected:items.0.sources.out_of_range".to_owned())
        );
        assert_eq!(fallback.body.text, no_ai.body.text);
        assert!(fallback.body.text.contains(PUBLIC_PENDING.trim_end()));
        assert!(!fallback.body.text.contains("Previous release only"));
    }
}

#[test]
fn public_changelog_rejects_reference_definition_before_changes() {
    let before = format!(
        "# Changelog

## [Unreleased]

{PUBLIC_PENDING}
[Unreleased]: https://example.com/compare/v1.2.3...HEAD
"
    );
    let fixture =
        public_changelog_fixture(r#"{"mode":"changelog-additions","language":"en"}"#, &before);
    let root = fixture.path();
    let develop = git(root, &["rev-parse", "develop"]);
    let main = git(root, &["rev-parse", "main"]);
    let manifest = std::fs::read(root.join("package.json")).unwrap();

    let (output, _) = release_with(root, &["patch", "--no-ai"]);

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("reference definition"), "{stderr}");
    assert_eq!(git(root, &["rev-parse", "develop"]), develop);
    assert_eq!(git(root, &["rev-parse", "main"]), main);
    assert_eq!(git(root, &["tag", "--list"]), "v1.2.3");
    assert_eq!(git(root, &["status", "--porcelain"]), "");
    assert_eq!(std::fs::read(root.join("package.json")).unwrap(), manifest);
    assert_eq!(
        std::fs::read(root.join("CHANGELOG.md")).unwrap(),
        before.as_bytes()
    );
}

#[test]
fn japanese_monthly_changelog_and_release_notes_keep_exact_bytes() {
    let fixture = section_fixture(r#"{"mode":"changelog-additions"}"#, UNRELEASED_CHANGELOG);
    let root = fixture.path();
    let path = root.join(".config/develop-tools.json");
    let mut manifest: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    manifest["release"]["changelogStamp"] = true.into();
    std::fs::write(path, serde_json::to_string_pretty(&manifest).unwrap()).unwrap();
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "declare Japanese stamps"]);
    let (output, _) = release_with(root, &["patch", "--no-ai"]);
    let tagged = assert_annotated_v124(root, &output);

    let expected_item = "- **刻印を足した（2026-10-20/[v1.2.4](https://github.com/example/notes-repo/releases/tag/v1.2.4)）**: 本文。";
    let expected_changelog = format!(
        "# CHANGELOG

## 2026-10

{expected_item}
- **前の版で出した（2026-10-19/v1.2.3）**: 本文。
"
    );
    assert_eq!(
        std::fs::read(root.join("CHANGELOG.md")).unwrap(),
        expected_changelog.as_bytes()
    );
    let expected_notes = format!(
        "変更範囲: [v1.2.3...v1.2.4](https://github.com/example/notes-repo/compare/v1.2.3...v1.2.4)

{expected_item}
"
    );
    let extract = extract_release(root, "HEAD", "v1.2.4", None)
        .unwrap()
        .render();
    assert_eq!(extract.as_bytes(), expected_notes.as_bytes());
    assert_eq!(
        tagged,
        format!(
            "{expected_notes}
"
        )
    );
}

fn assert_english_stamp_check(root: &Path) {
    use island_docs::records::{ChangelogStyle, FindingKind, inspect_changelog_with_style};
    let content = std::fs::read(root.join("CHANGELOG.md")).unwrap();
    let errors: Vec<_> = inspect_changelog_with_style(&content, ChangelogStyle::StampedEn)
        .into_iter()
        .filter(|finding| finding.kind == FindingKind::Error)
        .collect();
    assert!(errors.is_empty(), "{errors:?}");
}

#[test]
fn english_pending_commit_checks_then_moves_into_the_release_section_and_extracts() {
    let before = include_str!("english-section-before.txt");
    let fixture = english_stamp_fixture(before, "changelog-section");
    let root = fixture.path();
    assert_english_stamp_check(root);
    let (output, _) = release_with(root, &["patch", "--no-ai"]);
    let body = assert_annotated_v124(root, &output);
    let expected = include_str!("english-section-after.txt");
    assert_eq!(
        std::fs::read_to_string(root.join("CHANGELOG.md")).unwrap(),
        expected
    );
    assert_english_stamp_check(root);
    assert!(
        body.contains("Release summary stays.\n\n- **New (fast pane)**: Fix:"),
        "{body}"
    );
    assert!(!body.contains("Older summary"), "{body}");
    assert!(!body.contains("Independent paragraph"), "{body}");
    assert!(!body.contains("Standalone example"), "{body}");
    assert!(!body.contains("2026-11-11/"), "{body}");
    let fixed = FixedNotes::resolve(
        root,
        "v1.2.3",
        &git(root, &["rev-parse", "HEAD"]),
        "v1.2.4",
        None,
    )
    .unwrap();
    assert_eq!(fixed.extract().unwrap().items.len(), 1);
}

#[test]
fn english_cross_month_pending_checks_moves_and_extracts() {
    let input = "# Changelog\n\n> Older entries live in git history.\n\n## 2026-11\n\n### 1.2.4 (2026-11-11)\n\nRelease summary stays.\n\n## 2026-10\n\n- **October (2026-10-31/⏳, fast pane)**: Carried over.\n  Details remain.\n\n## 2026-09\n\n- **Past (2026-09-30/v1.2.3)**: Keep.\n";
    let expected = "# Changelog\n\n> Older entries live in git history.\n\n## 2026-11\n\n### 1.2.4 (2026-11-11)\n\nRelease summary stays.\n\n- **October (2026-10-31/[v1.2.4](https://github.com/example/notes-repo/releases/tag/v1.2.4), fast pane)**: Carried over.\n  Details remain.\n\n## 2026-10\n\n## 2026-09\n\n- **Past (2026-09-30/v1.2.3)**: Keep.\n";
    let fixture = english_stamp_fixture(input, "changelog-section");
    let root = fixture.path();
    assert_english_stamp_check(root);
    let (output, _) = release_with(root, &["patch", "--no-ai"]);
    let body = assert_annotated_v124(root, &output);
    assert_eq!(
        std::fs::read_to_string(root.join("CHANGELOG.md")).unwrap(),
        expected
    );
    assert_english_stamp_check(root);
    assert!(
        body.contains(
            "Release summary stays.\n\n- **October (fast pane)**: Carried over.\n  Details remain."
        ),
        "{body}"
    );
    assert!(!body.contains("Past"), "{body}");
    assert_eq!(git(root, &["status", "--porcelain"]), "");
}

#[test]
fn english_pending_block_moves_to_the_last_section_with_its_indented_fence() {
    let input = "# Changelog\n\n> Older entries live in git history.\n\n## 2026-11\n\n- **New (2026-11-11/⏳)**: Body.\n\n  ```md\n  - **Example (2026-11-11/⏳)**: Keep.\n  ```\n\n### 1.2.4 (2026-11-11)\n\nSummary without a final newline.";
    let expected = "# Changelog\n\n> Older entries live in git history.\n\n## 2026-11\n\n### 1.2.4 (2026-11-11)\n\nSummary without a final newline.\n\n- **New (2026-11-11/[v1.2.4](https://github.com/example/notes-repo/releases/tag/v1.2.4))**: Body.\n\n  ```md\n  - **Example (2026-11-11/⏳)**: Keep.\n  ```\n\n";
    let fixture = english_stamp_fixture(input, "changelog-section");
    let root = fixture.path();
    assert_english_stamp_check(root);
    let (output, _) = release_with(root, &["patch", "--no-ai"]);
    let body = assert_annotated_v124(root, &output);
    assert_eq!(
        std::fs::read_to_string(root.join("CHANGELOG.md")).unwrap(),
        expected
    );
    assert!(body.contains("Summary without a final newline."), "{body}");
    assert_english_stamp_check(root);
}

#[test]
fn english_moved_pending_commit_links_are_verified_before_any_version_write() {
    let input = "# Changelog\n\n> Older entries live in git history.\n\n## 2026-11\n\n- **New (2026-11-11/⏳)**: Body.\n\n### 1.2.4 (2026-11-11)\n\nSummary.\n";
    for first_release in [false, true] {
        for repo in ["other/repo", "example/notes-repo"] {
            let fixture = english_stamp_fixture(input, "changelog-section");
            let root = fixture.path();
            if first_release {
                git(root, &["tag", "-d", "v1.2.3"]);
            }
            let oid = git(root, &["rev-parse", "HEAD"]);
            let sha = &oid[..7];
            let suffix = format!("[{sha}](https://github.com/{repo}/commit/{sha})");
            let text = input.replace("Body.", &format!("Body. {suffix}"));
            std::fs::write(root.join("CHANGELOG.md"), &text).unwrap();
            git(root, &["add", "CHANGELOG.md"]);
            git(root, &["commit", "-qm", "pending with commit link"]);
            let before = git(root, &["rev-parse", "HEAD"]);
            let main = git(root, &["rev-parse", "main"]);
            let package = std::fs::read(root.join("package.json")).unwrap();
            let tags = git(root, &["tag", "--list"]);
            let (output, _) = release_with(root, &["patch", "--no-ai"]);
            if repo == "other/repo" {
                assert!(!output.status.success());
                assert!(String::from_utf8_lossy(&output.stderr).contains("commit_link"));
                assert_eq!(git(root, &["rev-parse", "HEAD"]), before);
                assert_eq!(git(root, &["rev-parse", "main"]), main);
                assert_eq!(git(root, &["tag", "--list"]), tags);
                assert_eq!(std::fs::read(root.join("package.json")).unwrap(), package);
                assert_eq!(
                    std::fs::read_to_string(root.join("CHANGELOG.md")).unwrap(),
                    text
                );
            } else {
                let body = assert_annotated_v124(root, &output);
                assert!(body.contains(&suffix), "{body}");
                let stamped = std::fs::read_to_string(root.join("CHANGELOG.md")).unwrap();
                assert!(stamped.contains(&format!("Body. {suffix}")), "{stamped}");
                assert!(stamped.contains("New (2026-11-11/[v1.2.4]"), "{stamped}");
                assert_english_stamp_check(root);
            }
            assert_eq!(git(root, &["status", "--porcelain"]), "");
        }
    }
}

#[test]
fn english_stamp_preserves_supplements_existing_versions_fences_and_line_endings() {
    let before = "- **New (2026-11-11/⏳, 2026-11-10/v1.2.3)**: Body /⏳.\r\n  - **Nested (2026-11-11/⏳)**: Keep.\r\n```md\r\n- **Example (2026-11-11/⏳)**: Keep.\r\n```\r\n- **Past (2026-11-10/v1.2.3)**: Keep.\r\n- **Linked (2026-11-09/[v1.2.2](https://github.com/example/notes-repo/releases/tag/v1.2.2))**: Keep.";
    let expected = "- **New (2026-11-11/[v1.2.4](https://github.com/example/notes-repo/releases/tag/v1.2.4), 2026-11-10/v1.2.3)**: Body /⏳.\r\n  - **Nested (2026-11-11/⏳)**: Keep.\r\n```md\r\n- **Example (2026-11-11/⏳)**: Keep.\r\n```\r\n- **Past (2026-11-10/v1.2.3)**: Keep.\r\n- **Linked (2026-11-09/[v1.2.2](https://github.com/example/notes-repo/releases/tag/v1.2.2))**: Keep.";
    let version = "1.2.4".parse().unwrap();
    assert_eq!(
        develop_release::stamp_changelog_with_language(
            before,
            version,
            "example/notes-repo",
            NotesLanguage::En
        ),
        (expected.to_owned(), 1)
    );
    assert_eq!(
        develop_release::stamp_changelog_with_language(
            expected,
            version,
            "example/notes-repo",
            NotesLanguage::En
        ),
        (expected.to_owned(), 0)
    );
    assert_eq!(
        develop_release::stamp_changelog(before, version, "example/notes-repo"),
        (before.to_owned(), 0)
    );
}

#[test]
fn english_section_errors_leave_every_file_branch_and_tag_unchanged() {
    let valid = "# Changelog\n\n> Older entries live in git history.\n\n## 2026-11\n\n- **New (2026-11-11/⏳)**: Body.\n\n### 1.2.4 (2026-11-11)\n\nRelease summary.\n";
    for (input, code, detail) in [
        (
            valid.replace("New (2026-11-11", "New (2026-11-12"),
            "changelog_section_date",
            "New",
        ),
        (
            format!("{valid}\n## 2026-12\n\n- **Future item (2026-12-01/⏳)**: Body.\n"),
            "changelog_section_date",
            "Future item",
        ),
        (
            valid.replace(
                "/⏳",
                "/[v1.2.3](https://github.com/wrong/repo/releases/tag/v1.2.3)",
            ),
            "changelog_stamp_invalid",
            "origin",
        ),
        (
            valid.replace(
                "/⏳",
                "/[v1.2.4](https://github.com/example/notes-repo/releases/tag/v1.2.3)",
            ),
            "changelog_stamp_invalid",
            "",
        ),
        (valid.replace("Release summary.", ""), "section_empty", ""),
        (
            valid.replace(
                "Release summary.",
                "- **Already (2026-11-11/v1.2.4)**: Existing item without a summary.",
            ),
            "changelog_section_summary_missing",
            "要約段落",
        ),
        (
            format!("{valid}\n### 1.2.4 (2026-11-11)\n\nDuplicate.\n"),
            "section_duplicate",
            "",
        ),
        (
            valid.replace("### 1.2.4 (2026-11-11)", "### 1.2.5 (2026-11-11)"),
            "section_missing",
            "",
        ),
        (
            valid.replace("/⏳", "/v1.2.3"),
            "changelog_section_pending_empty",
            "",
        ),
        (
            format!(
                "{valid}\n### 1.2.3 (2026-11-10)\n\n- **Old pending (2026-11-10/⏳)**: Keep.\n"
            ),
            "changelog_section_pending:",
            "Old pending (2026-11)",
        ),
    ] {
        let fixture = english_stamp_fixture(&input, "changelog-section");
        let root = fixture.path();
        let head = git(root, &["rev-parse", "HEAD"]);
        let main = git(root, &["rev-parse", "main"]);
        let package = std::fs::read(root.join("package.json")).unwrap();
        let (output, _) = release_with(root, &["patch", "--no-ai"]);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{input}");
        assert!(stderr.contains(code) && stderr.contains(detail), "{stderr}");
        assert_eq!(
            std::fs::read_to_string(root.join("CHANGELOG.md")).unwrap(),
            input
        );
        assert_eq!(std::fs::read(root.join("package.json")).unwrap(), package);
        assert_eq!(git(root, &["rev-parse", "HEAD"]), head);
        assert_eq!(git(root, &["rev-parse", "main"]), main);
        assert_eq!(git(root, &["tag", "--list"]), "v1.2.3");
        assert_eq!(git(root, &["status", "--porcelain"]), "");
    }
}

#[test]
fn english_monthly_additions_stamp_pending_and_exclude_other_versions() {
    let before = "# Changelog\n\n> Older entries live in git history.\n\n## 2026-11\n\n- **New (2026-11-11/⏳, fast pane)**: Body.\n\n- **Old (2026-11-10/v1.2.2)**: Old body.\n";
    let fixture = english_stamp_fixture(before, "changelog-additions");
    let root = fixture.path();
    assert_english_stamp_check(root);
    let (output, _) = release_with(root, &["patch", "--no-ai"]);
    let body = assert_annotated_v124(root, &output);
    assert_english_stamp_check(root);
    assert!(body.contains("New (2026-11-11/[v1.2.4]"), "{body}");
    assert!(!body.contains("Old body"), "{body}");
    let extract = extract_release(root, "HEAD", "v1.2.4", None).unwrap();
    assert_eq!(extract.language, NotesLanguage::En);
    assert_eq!(extract.items.len(), 1);
}

#[test]
fn english_additions_ai_input_removes_the_stamp_but_keeps_the_supplement() {
    let fixture = english_stamp_fixture(
        "# Changelog\n\n## 2026-11\n\n- **New (2026-11-11/⏳, fast pane)**: Body.\n",
        "changelog-additions",
    );
    let root = fixture.path();
    let declared = develop_release::release_notes::declared_notes(root)
        .unwrap()
        .unwrap();
    let extract = prepare_notes(root, declared, "v1.2.4")
        .unwrap()
        .extract(root, "HEAD")
        .unwrap();
    let env = NotesEnv::new(Some(&full_settings()));
    let transport = CountingTransport::json(
        serde_json::json!({"summary":"New behavior.","items":[{"text":"Body.","sources":[1]}]}),
    );
    let runtime = AiRuntime {
        home: env.temp.path().to_owned(),
        op_program: FAKE_OP.into(),
        op_service_account_token: Some("fixture".to_owned()),
        transport: &transport,
    };
    release_body(
        &extract,
        NotesPlan::Ai {
            audience: Audience::Private,
        },
        false,
        &env.settings(),
        &runtime,
    );
    let request = transport.last_body.borrow();
    let input = request.as_ref().expect("AI transport called")["messages"][0]["content"]
        .as_str()
        .unwrap();
    assert!(input.contains("New (fast pane)"), "{input}");
    assert!(
        !input.contains("2026-11-11") && !input.contains("/⏳"),
        "{input}"
    );
}

fn monthly_first_fixture(changelog: &str) -> (Fixture, String) {
    let fixture = notes_fixture(Some(AI_PRIVATE), None);
    let root = fixture.path();
    git(root, &["tag", "-d", "v1.2.3"]);
    let mut manifest: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(root.join(".config/develop-tools.json")).unwrap(),
    )
    .unwrap();
    manifest["release"]["changelogStamp"] = true.into();
    std::fs::write(
        root.join(".config/develop-tools.json"),
        format!("{}\n", serde_json::to_string_pretty(&manifest).unwrap()),
    )
    .unwrap();
    std::fs::write(root.join("CHANGELOG.md"), changelog).unwrap();
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "monthly changelog"]);
    let empty_tree = git(root, &["hash-object", "-w", "-t", "tree", "--stdin"]);
    (fixture, empty_tree)
}

fn assert_first_release_unchanged(root: &Path, before: &str, output: &Output) {
    assert!(!output.status.success());
    assert_eq!(git(root, &["rev-parse", "develop"]), before);
    assert_eq!(
        git(root, &["rev-parse", "main"]),
        git(root, &["merge-base", "main", "develop"])
    );
    assert!(git(root, &["tag", "--list"]).is_empty());
    assert_eq!(git(root, &["status", "--porcelain"]), "");
}

#[test]
fn monthly_first_release_requires_an_explicit_base_before_writing() {
    let (fixture, _) =
        monthly_first_fixture("# CHANGELOG\n\n## 2026-10\n\n- **First（2026-10-01/⏳）**: done\n");
    let root = fixture.path();
    let before = git(root, &["rev-parse", "HEAD"]);
    let (output, _) = release_with(root, &["patch", "--no-ai"]);
    assert_first_release_unchanged(root, &before, &output);
    assert!(String::from_utf8_lossy(&output.stderr).contains("first_release_base_required"));
}

#[test]
fn monthly_first_release_rejects_an_ambiguous_base_before_writing() {
    let (fixture, _) =
        monthly_first_fixture("# CHANGELOG\n\n## 2026-10\n\n- **First（2026-10-01/⏳）**: done\n");
    let root = fixture.path();
    let before = git(root, &["rev-parse", "HEAD"]);
    let (output, _) = release_with(root, &["patch", "--first-release-base", "HEAD", "--no-ai"]);
    assert_first_release_unchanged(root, &before, &output);
    assert!(String::from_utf8_lossy(&output.stderr).contains("first_release_base_invalid"));
}

#[test]
fn monthly_first_release_rejects_a_base_that_omits_pending_items() {
    let (fixture, _) =
        monthly_first_fixture("# CHANGELOG\n\n## 2026-10\n\n- **First（2026-10-01/⏳）**: done\n");
    let root = fixture.path();
    let before = git(root, &["rev-parse", "HEAD"]);
    let (output, _) = release_with(root, &["patch", "--first-release-base", &before, "--no-ai"]);
    assert_first_release_unchanged(root, &before, &output);
    assert!(String::from_utf8_lossy(&output.stderr).contains("first_release_base_invalid"));
}

#[test]
fn an_existing_tag_rejects_the_initial_base_without_writing() {
    let fixture = notes_fixture(Some(AI_PRIVATE), Some(NOTES_ITEM));
    let root = fixture.path();
    let before = git(root, &["rev-parse", "HEAD"]);
    let (output, _) = release_with(root, &["patch", "--first-release-base", &before, "--no-ai"]);
    assert!(!output.status.success());
    assert_eq!(git(root, &["rev-parse", "HEAD"]), before);
    assert_eq!(git(root, &["tag", "--list"]), "v1.2.3");
    assert!(String::from_utf8_lossy(&output.stderr).contains("first_release_base_invalid"));
}

#[test]
fn monthly_first_release_rejects_empty_body_before_writing() {
    let (fixture, base) = monthly_first_fixture("# CHANGELOG\n\n## 2026-10\n\nNo monthly items.\n");
    let root = fixture.path();
    let before = git(root, &["rev-parse", "HEAD"]);
    let (output, _) = release_with(root, &["patch", "--first-release-base", &base, "--no-ai"]);
    assert_first_release_unchanged(root, &before, &output);
    assert!(String::from_utf8_lossy(&output.stderr).contains("first_release_body_empty"));
}

#[test]
fn monthly_first_release_stamps_every_pending_item_and_annotates_the_tag() {
    let (fixture, base) = monthly_first_fixture(
        "# CHANGELOG\n\n## 2026-10\n\n- **First（2026-10-01/⏳）**: done\n\n## 2026-11\n\n- **Second（2026-11-02/⏳）**: done\n\n```md\n- **Example（2026-11-03/⏳）**: sample\n```\n",
    );
    let root = fixture.path();
    let (output, _) = release_with(root, &["patch", "--first-release-base", &base, "--no-ai"]);
    let body = assert_annotated_v124(root, &output);
    assert!(body.contains("First（2026-10-01/[v1.2.4]"));
    assert!(body.contains("Second（2026-11-02/[v1.2.4]"));
    assert!(!body.contains("Example"));
    assert!(!body.contains("## 1.2.4"));
    let stamped = std::fs::read_to_string(root.join("CHANGELOG.md")).unwrap();
    assert!(stamped.contains("First（2026-10-01/[v1.2.4]"));
    assert!(stamped.contains("Second（2026-11-02/[v1.2.4]"));
    assert!(stamped.contains("Example（2026-11-03/⏳）"));
    assert_eq!(git(root, &["status", "--porcelain"]), "");
}

#[test]
fn monthly_first_release_uses_english_for_the_base_label_when_declared() {
    let (fixture, base) =
        monthly_first_fixture("# CHANGELOG\n\n## 2026-10\n\n- **First (2026-10-01/⏳)**: done\n");
    let root = fixture.path();
    let manifest = root.join(".config/develop-tools.json");
    let text = std::fs::read_to_string(&manifest).unwrap();
    std::fs::write(
        &manifest,
        text.replace(
            "\"audience\": \"private\"",
            "\"audience\": \"private\", \"language\": \"en\"",
        ),
    )
    .unwrap();
    git(root, &["add", ".config/develop-tools.json"]);
    git(root, &["commit", "-qm", "english release notes"]);

    let (output, _) = release_with(root, &["patch", "--first-release-base", &base, "--no-ai"]);
    let body = assert_annotated_v124(root, &output);
    assert!(
        body.starts_with(&format!("Changes: Initial release (base {base})\n\n")),
        "{body}"
    );
}

#[test]
fn declared_first_release_annotates_the_tag_with_only_the_version_section() {
    for notes in [
        AI_PRIVATE,
        r#"{"mode":"changelog-additions"}"#,
        SECTION_MODE,
    ] {
        let fixture = section_fixture(notes, SECTION_CHANGELOG);
        let root = fixture.path();
        git(root, &["tag", "-d", "v1.2.3"]);

        let (output, _home) = release_with(root, &["patch"]);

        let contents = assert_annotated_v124(root, &output);
        assert_eq!(
            contents.trim_end(),
            "Lineup lists schedules.\n\n- Feature: **Schedule list** lets people pick a schedule from a list.\n- Fix: **Doctor** reports a starting daemon separately."
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            stdout.contains("本文: 前 tag が無いため、推論せず CHANGELOG の版の節を抽出"),
            "{stdout}"
        );
    }
}

#[test]
fn first_release_skips_inference_even_with_complete_ai_settings() {
    let fixture = section_fixture(AI_PRIVATE, SECTION_CHANGELOG);
    let root = fixture.path();
    git(root, &["tag", "-d", "v1.2.3"]);
    let env = NotesEnv::new(Some(&full_settings()));
    let transport = CountingTransport::json(serde_json::json!({}));
    let declared = develop_release::release_notes::declared_notes(root)
        .unwrap()
        .unwrap();
    let prepared = prepare_notes(root, declared, "v1.2.4").unwrap();

    let body = prepared
        .body(
            root,
            "HEAD",
            false,
            &env.settings(),
            &env.runtime(&transport),
        )
        .unwrap();

    assert!(
        body.text.starts_with("Lineup lists schedules.\n"),
        "{}",
        body.text
    );
    assert_eq!(body.source, BodySource::FirstRelease);
    assert_eq!(transport.calls.get(), 0);
    assert!(env.ledger_rows().is_empty());
    assert!(!fallback_log(root).exists());
}

fn assert_section_body(contents: &str) {
    assert!(
        contents.starts_with(
            "変更範囲: [v1.2.3...v1.2.4](https://github.com/example/notes-repo/compare/v1.2.3...v1.2.4)\n\nLineup lists schedules.\n\n- Feature: **Schedule list**"
        ),
        "{contents}"
    );
    assert!(contents.contains("- Fix: **Doctor**"), "{contents}");
    assert!(!contents.contains("## 1.2.4"), "{contents}");
    assert!(!contents.contains("Older"), "{contents}");
}

#[test]
fn section_mode_release_annotates_the_tag_with_the_version_section() {
    let fixture = section_fixture(SECTION_MODE, SECTION_CHANGELOG);
    let root = fixture.path();

    let (output, _home) = release_with(root, &["patch"]);

    let contents = assert_annotated_v124(root, &output);
    assert_section_body(&contents);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("本文: CHANGELOG の抽出"), "{stdout}");
}

/// 公開 repo の AI 宣言は、照合の材料が無ければ版の節に戻して注釈付き tag を作る。
#[test]
fn public_ai_release_without_settings_falls_back_to_the_version_section() {
    let fixture = section_fixture(AI_SECTION_PUBLIC, SECTION_CHANGELOG);
    let root = fixture.path();

    let (output, home) = release_with(root, &["patch"]);

    let contents = assert_annotated_v124(root, &output);
    assert_section_body(&contents);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("本文: fallback（"), "{stdout}");
    assert!(!home.path().join(".local").exists());
}

/// AI の入力は版の節のトップレベルの箇条。番号は節の箇条を指す。
#[test]
fn ai_input_for_a_section_fallback_is_the_section_items() {
    let fixture = section_fixture(AI_SECTION_PUBLIC, SECTION_CHANGELOG);
    let root = fixture.path();
    let env = NotesEnv::new(Some(&full_settings()));
    let transport = CountingTransport::json(serde_json::json!({
        "summary": "予定を一覧から選べます。",
        "items": [
            {"text": "予定を一覧から選べます。", "sources": [1]},
            {"text": "起動中の表示を分けました。", "sources": [2]},
        ],
    }));
    let declared = DeclaredNotes {
        plan: NotesPlan::Ai {
            audience: Audience::Public,
        },
        source: NotesSource::ChangelogSection,
        language: NotesLanguage::Ja,
    };
    let prepared = prepare_notes(root, declared, "v1.2.4").unwrap();
    let extract = prepared.extract(root, "HEAD").unwrap();
    assert_eq!(extract.items.len(), 2, "{:?}", extract.items);

    let body = release_body(
        &extract,
        prepared.plan(),
        false,
        &env.settings(),
        &env.runtime(&transport),
    );

    assert_eq!(transport.calls.get(), 1);
    assert_eq!(
        body.source,
        BodySource::Ai {
            dictionary_missing: false
        }
    );
    assert!(
        body.text.ends_with("compare/v1.2.3...v1.2.4)\n"),
        "{}",
        body.text
    );
}

/// 版の節が使えなければ、AI の宣言でも版 commit と tag を作らずに理由 code で止める。
#[test]
fn an_unusable_version_section_refuses_before_writing_with_its_reason() {
    let missing = "# Changelog\n\n## Unreleased\n\n## 1.2.3 (2026-10-19)\n\n- older\n";
    let undated = "# Changelog\n\n## 1.2.4\n\n- undated\n";
    let duplicate = "## 1.2.4 (2026-10-21)\n\n- a\n\n## [1.2.4] - 2026-10-21\n\n- b\n";
    let empty = "## 1.2.4 (2026-10-21)\n\n## 1.2.3 (2026-10-19)\n\n- older\n";
    // 行頭が字下げの見出しは見出しではない（読み取りで先頭の空白を落とさない）。
    let indented = "    ## 1.2.4 (2026-10-21)\n\n- item\n";
    for notes in [SECTION_MODE, AI_SECTION_PUBLIC] {
        for (changelog, code) in [
            (missing, "section_missing"),
            (indented, "section_missing"),
            (undated, "section_missing"),
            (duplicate, "section_duplicate"),
            (empty, "section_empty"),
        ] {
            let fixture = section_fixture(notes, changelog);
            let root = fixture.path();
            let head = git(root, &["rev-parse", "HEAD"]);

            let (output, _home) = release_with(root, &["patch", "--no-ai"]);

            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(!output.status.success(), "{notes} {changelog:?}");
            assert!(stderr.contains(code), "{stderr}");
            assert_eq!(git(root, &["rev-parse", "HEAD"]), head);
            assert_eq!(git(root, &["status", "--porcelain"]), "");
            assert_eq!(git(root, &["tag", "--list"]), "v1.2.3");
        }
    }
}

/// CHANGELOG.md が無いときも section_missing で止め、message で節が無いのと区別する。
#[test]
fn a_missing_changelog_refuses_with_section_missing_and_says_so() {
    let fixture = notes_fixture(Some(SECTION_MODE), None);
    let root = fixture.path();
    git(root, &["rm", "-q", "CHANGELOG.md"]);
    git(root, &["commit", "-qm", "drop changelog"]);
    let head = git(root, &["rev-parse", "HEAD"]);

    let (output, _home) = release_with(root, &["patch"]);

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success());
    assert!(stderr.contains("section_missing"), "{stderr}");
    assert!(stderr.contains("CHANGELOG.md がありません"), "{stderr}");
    assert_eq!(git(root, &["rev-parse", "HEAD"]), head);
    assert_eq!(git(root, &["tag", "--list"]), "v1.2.3");
}

#[test]
fn english_ai_section_notes_use_the_english_purpose_once_and_public_checks() {
    let declaration =
        r#"{"mode":"ai","fallback":"changelog-section","audience":"public","language":"en"}"#;
    let fixture = notes_fixture(Some(declaration), Some(NOTES_ITEM));
    let root = fixture.path();
    std::fs::write(
        root.join("CHANGELOG.md"),
        "# Changelog\n\n## 1.2.4 (2026-11-04)\n\n- Fixed selection.\n- Improved display.\n",
    )
    .unwrap();
    git(root, &["add", "CHANGELOG.md"]);
    git(root, &["commit", "-qm", "section notes"]);
    let declared = develop_release::release_notes::declared_notes(root)
        .unwrap()
        .unwrap();
    assert_eq!(
        declared.plan,
        NotesPlan::Ai {
            audience: Audience::Public
        }
    );
    let prepared = develop_release::release_notes::prepare_notes(root, declared, "v1.2.4").unwrap();
    let extract = prepared.extract(root, "HEAD").unwrap();
    assert_eq!(extract.items, ["- Fixed selection.", "- Improved display."]);
    let env = NotesEnv::new(Some(&full_settings().replace("社内語", "private-term")));
    for (summary, source) in [
        (
            "Selection improved.",
            BodySource::Ai {
                dictionary_missing: false,
            },
        ),
        (
            "A PRIVATE-TERM change.",
            BodySource::Fallback("output_rejected:summary.term".to_owned()),
        ),
        (
            "Updated Secret-Repo.",
            BodySource::Fallback("output_rejected:summary.internal_name".to_owned()),
        ),
    ] {
        let transport = CountingTransport::json(
            serde_json::json!({"summary":summary,"items":[{"text":"Fixed selection.","sources":[1]}]}),
        );
        let body = release_body(
            &extract,
            prepared.plan(),
            false,
            &env.settings(),
            &env.runtime(&transport),
        );
        assert_eq!(transport.calls.get(), 1);
        assert_eq!(body.source, source);
        let purpose = island_llm::purpose::find("release-notes-en").unwrap();
        assert_eq!(
            transport.last_body.borrow().as_ref().unwrap()["messages"][0]["content"],
            format!(
                "{}[1] - Fixed selection.\n[2] - Improved display.\n",
                purpose.instruction
            )
        );
        if matches!(source, BodySource::Ai { .. }) {
            assert!(body.text.starts_with("Selection improved.\n"));
            assert!(body.text.contains("See [v1.2.3...v1.2.4]"));
        } else {
            assert_eq!(body.text, extract.render());
        }
    }
    let rows = env.ledger_rows();
    assert_eq!(rows.len(), 3);
    assert!(rows.iter().all(|row| row["purpose"] == "release-notes-en"));
    let transport = CountingTransport::json(serde_json::json!({}));
    let body = release_body(
        &extract,
        prepared.plan(),
        true,
        &env.settings(),
        &env.runtime(&transport),
    );
    assert_eq!(transport.calls.get(), 0);
    assert_eq!(body.source, BodySource::NoAi);
    assert_eq!(body.text, extract.render());
}

#[test]
fn english_ai_release_with_no_ai_accepts_the_declaration_and_tags() {
    let declaration =
        r#"{"mode":"ai","fallback":"changelog-additions","audience":"public","language":"en"}"#;
    let fixture = notes_fixture(Some(declaration), Some("- **Selection improved**"));
    let (output, _home) = release_with(fixture.path(), &["patch", "--no-ai"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(git(fixture.path(), &["cat-file", "-t", "v1.2.4"]), "tag");
    assert!(tag_contents(fixture.path(), "v1.2.4").starts_with("Compare:"));
}

#[test]
fn compact_stamp_preserves_bytes_and_is_idempotent_without_final_newline() {
    let version = "1.2.4".parse().unwrap();
    let text = "- **題 ⏳（2026-11-05/⏳、補足）**: 本文 ⏳\r\n- **末尾（2026-11-05/⏳）**: 本文";
    let expected = "- **題 ⏳（2026-11-05/[v1.2.4](https://github.com/owner/repo/releases/tag/v1.2.4)、補足）**: 本文 ⏳\r\n- **末尾（2026-11-05/[v1.2.4](https://github.com/owner/repo/releases/tag/v1.2.4)）**: 本文";
    assert_eq!(
        develop_release::stamp_changelog(text, version, "owner/repo"),
        (expected.to_owned(), 2)
    );
    assert_eq!(
        develop_release::stamp_changelog(expected, version, "owner/repo"),
        (expected.to_owned(), 0)
    );
}

#[test]
fn section_ai_input_does_not_parse_a_normalized_supplement_as_a_second_stamp() {
    for (language, item, expected, purpose_name, summary) in [
        (
            NotesLanguage::Ja,
            "- **題（2026-11-09/⏳、2026-11-08/v1.2.3）**: 本文",
            "- **題（2026-11-08/v1.2.3）**: 本文",
            "release-notes",
            "表示を改善しました。",
        ),
        (
            NotesLanguage::En,
            "- **Title (2026-11-09/⏳, 2026-11-08/v1.2.3)**: Body",
            "- **Title (2026-11-08/v1.2.3)**: Body",
            "release-notes-en",
            "Display improved.",
        ),
    ] {
        let fixture = section_fixture(
            AI_SECTION_PUBLIC,
            &format!("## 2026-11\n### 1.2.4 (2026-11-09)\n\n{item}\n"),
        );
        let root = fixture.path();
        let env = NotesEnv::new(Some(&full_settings()));
        let transport = CountingTransport::json(serde_json::json!({
            "summary": summary,
            "items": [{"text": summary, "sources": [1]}],
        }));
        let declared = DeclaredNotes {
            plan: NotesPlan::Ai {
                audience: Audience::Public,
            },
            source: NotesSource::ChangelogSection,
            language,
        };
        let prepared = prepare_notes(root, declared, "v1.2.4").unwrap();
        let extract = prepared.extract(root, "HEAD").unwrap();
        assert_eq!(extract.items, [expected]);
        assert!(extract.render().contains(expected));
        let body = release_body(
            &extract,
            prepared.plan(),
            false,
            &env.settings(),
            &env.runtime(&transport),
        );
        assert!(
            matches!(body.source, BodySource::Ai { .. }),
            "{:?}",
            body.source
        );
        assert_eq!(transport.calls.get(), 1);
        let purpose = island_llm::purpose::find(purpose_name).unwrap();
        assert_eq!(
            transport.last_body.borrow().as_ref().unwrap()["messages"][0]["content"],
            format!("{}[1] {expected}\n", purpose.instruction)
        );
    }
}

const SUBSET_ENTRIES: &str = r#"{"path":"core/Cargo.toml","kind":"cargo-workspace"},{"path":"core/Cargo.lock","kind":"cargo-lock"},{"path":"trainer/Cargo.lock","kind":"cargo-lock-subset","manifest":"trainer/Cargo.toml"}"#;

fn subset_fixture() -> Fixture {
    let dir = tempfile::Builder::new()
        .prefix("develop-meta-subset-")
        .tempdir()
        .unwrap();
    let root = dir.path().join("repo");
    for path in ["core/a", "core/b", "core/c", "trainer"] {
        std::fs::create_dir_all(root.join(path)).unwrap();
    }
    std::fs::write(root.join("core/Cargo.toml"), "[workspace]\nmembers=[\"a\",\"b\",\"c\"]\n[workspace.package]\nversion=\"0.1.0\" # keep workspace\n").unwrap();
    for (path, name, deps) in [
        ("a", "engine", "[dependencies]\nboard={path=\"../b\"}\n"),
        ("b", "board", ""),
        ("c", "unused", ""),
    ] {
        std::fs::write(
            root.join(format!("core/{path}/Cargo.toml")),
            format!("[package]\nname=\"{name}\"\nversion.workspace=true\n{deps}"),
        )
        .unwrap();
    }
    std::fs::write(root.join("trainer/Cargo.toml"), "[workspace]\n[package]\nname=\"trainer\"\nversion=\"9.0.0\"\n[dependencies]\nengine={path=\"../core/a\"}\n").unwrap();
    std::fs::write(root.join("core/Cargo.lock"), "# core lock\nversion=3\n\n[[package]]\nname=\"engine\"\nversion=\"0.1.0\" # keep engine\n\n[[package]]\nname=\"board\"\nversion=\"0.1.0\"\n\n[[package]]\nname=\"unused\"\nversion=\"0.1.0\"\n").unwrap();
    std::fs::write(root.join("trainer/Cargo.lock"), "# trainer lock\nversion=3\n\n[[package]]\nname=\"trainer\"\nversion=\"9.0.0\"\ndependencies=[\"engine\",\"serde\"]\n\n[[package]]\nname=\"engine\"\nversion=\"0.1.0\" # keep engine\ndependencies=[\"board\"]\n\n[[package]]\nname=\"board\"\nversion=\"0.1.0\"\n\n[[package]]\nname=\"serde\"\nversion=\"1.0.0\"\nsource=\"registry+https://github.com/rust-lang/crates.io-index\"\nchecksum=\"keep-external\"\n").unwrap();
    declaration(&root, Some("develop"), SUBSET_ENTRIES);
    git_fixture(dir, root)
}

#[test]
fn subset_declaration_loads_two_of_three_workspace_packages() {
    let fixture = subset_fixture();
    let versions = develop_release::version_files::VersionFiles::load(fixture.path())
        .unwrap_or_else(|error| panic!("declared subset must load: {error}"));
    assert_eq!(versions.current().to_string(), "0.1.0");
    assert_eq!(git(fixture.path(), &["status", "--porcelain"]), "");
}

fn subset_load_error(root: &Path) -> String {
    let paths = git(root, &["ls-files"]);
    let snapshot = || {
        paths
            .lines()
            .map(|path| (path.to_owned(), std::fs::read(root.join(path)).ok()))
            .collect::<Vec<_>>()
    };
    let before = snapshot();
    let refs = git(root, &["show-ref"]);
    let error = develop_release::version_files::VersionFiles::load(root)
        .err()
        .expect("invalid subset must fail");
    assert_eq!(snapshot(), before, "load must leave file bytes unchanged");
    assert_eq!(
        git(root, &["show-ref"]),
        refs,
        "load must leave refs unchanged"
    );
    error
}

#[test]
fn subset_versioned_lock_reference_is_rejected_before_writing() {
    let fixture = subset_fixture();
    let root = fixture.path();
    let lock = root.join("trainer/Cargo.lock");
    let text = std::fs::read_to_string(&lock)
        .unwrap()
        .replace("\"engine\",\"serde\"", "\"engine 0.1.0\",\"serde\"");
    // A registry package with the same name makes the qualified reference necessary.
    std::fs::write(&lock, format!("{text}\n[[package]]\nname=\"engine\"\nversion=\"2.0.0\"\nsource=\"registry+https://github.com/rust-lang/crates.io-index\"\n")).unwrap();
    let error = subset_load_error(root);
    assert!(error.contains("subset_dependency_unsupported"), "{error}");
}

fn duplicate_subset_package(lock: &str) {
    let fixture = subset_fixture();
    let path = fixture.path().join(lock);
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(
        path,
        format!("{text}\n[[package]]\nname=\"board\"\nversion=\"0.1.0\"\n"),
    )
    .unwrap();
    let error = subset_load_error(fixture.path());
    assert!(error.contains("重複"), "{error}");
}

#[test]
fn subset_duplicate_source_less_entry_is_rejected() {
    duplicate_subset_package("trainer/Cargo.lock");
}

#[test]
fn subset_main_lock_duplicate_source_less_entry_is_rejected() {
    duplicate_subset_package("core/Cargo.lock");
}

#[test]
fn subset_rejects_a_main_package_outside_the_static_closure() {
    let fixture = subset_fixture();
    let root = fixture.path();
    let lock = root.join("trainer/Cargo.lock");
    let text = std::fs::read_to_string(&lock).unwrap();
    std::fs::write(
        lock,
        format!("{text}\n[[package]]\nname=\"unused\"\nversion=\"0.1.0\"\n"),
    )
    .unwrap();
    let error = subset_load_error(root);
    assert!(error.contains("subset_unexpected_package"), "{error}");
}

#[test]
fn subset_schema_and_workspace_positions_are_validated() {
    for (entry, reason) in [
        (
            r#"{"path":"trainer/Cargo.lock","kind":"cargo-lock-subset"}"#,
            "manifest",
        ),
        (
            r#"{"path":"trainer/Cargo.lock","kind":"cargo-lock-subset","manifest":null}"#,
            "string",
        ),
        (
            r#"{"path":"trainer/Cargo.lock","kind":"cargo-lock-subset","manifest":42}"#,
            "string",
        ),
        (
            r#"{"path":"trainer/Cargo.lock","kind":"cargo-lock-subset","manifest":""}"#,
            "subset_manifest_invalid",
        ),
        (
            r#"{"path":"trainer/Cargo.lock","kind":"cargo-lock-subset","manifest":"core/Cargo.toml"}"#,
            "位置",
        ),
        (
            r#"{"path":"trainer/Cargo.lock","kind":"cargo-lock-subset","manifest":"../trainer/Cargo.toml"}"#,
            "subset_manifest_invalid",
        ),
        (
            r#"{"path":"/trainer/Cargo.lock","kind":"cargo-lock-subset","manifest":"/trainer/Cargo.toml"}"#,
            "subset_manifest_invalid",
        ),
        (
            r#"{"path":"trainer/Cargo.lock","kind":"cargo-lock-subset","manifest":"trainer/Cargo.toml","extra":true}"#,
            "unknown field",
        ),
        (
            r#"{"path":"core/Cargo.lock","kind":"cargo-lock","manifest":"core/Cargo.toml"}"#,
            "manifest",
        ),
    ] {
        let fixture = subset_fixture();
        let entries = format!(
            r#"{{"path":"core/Cargo.toml","kind":"cargo-workspace"}},{{"path":"core/Cargo.lock","kind":"cargo-lock"}},{entry}"#
        );
        declaration(fixture.path(), Some("develop"), &entries);
        let error = subset_load_error(fixture.path());
        assert!(error.contains(reason), "{entry}: {error}");
    }
}

#[test]
fn subset_missing_files_entries_and_versions_fail_without_repairs() {
    for missing in [
        "trainer/Cargo.lock",
        "trainer/Cargo.toml",
        "core/Cargo.lock",
        "core/Cargo.toml",
    ] {
        let fixture = subset_fixture();
        std::fs::remove_file(fixture.path().join(missing)).unwrap();
        let error = subset_load_error(fixture.path());
        assert!(error.contains(missing), "{error}");
    }
    for lock in ["core/Cargo.lock", "trainer/Cargo.lock"] {
        for replacement in ["", "[[package]]\nname=\"board\"\nversion=\"0.0.9\"\n"] {
            let fixture = subset_fixture();
            let path = fixture.path().join(lock);
            let text = std::fs::read_to_string(&path).unwrap().replace(
                "[[package]]\nname=\"board\"\nversion=\"0.1.0\"\n",
                replacement,
            );
            std::fs::write(&path, text).unwrap();
            let error = subset_load_error(fixture.path());
            assert!(error.contains(lock), "{error}");
        }
    }
    let fixture = subset_fixture();
    declaration(
        fixture.path(),
        Some("develop"),
        r#"{"path":"core/Cargo.toml","kind":"cargo-workspace"},{"path":"trainer/Cargo.lock","kind":"cargo-lock-subset","manifest":"trainer/Cargo.toml"}"#,
    );
    assert!(subset_load_error(fixture.path()).contains("subset_main_lock_missing"));
    let fixture = subset_fixture();
    std::fs::write(
        fixture.path().join("trainer/Cargo.toml"),
        "[package]\nname=\"trainer\"\nversion=\"9.0.0\"\n",
    )
    .unwrap();
    assert!(subset_load_error(fixture.path()).contains("subset_workspace_invalid"));
    let fixture = subset_fixture();
    std::fs::write(
        fixture.path().join("trainer/Cargo.toml"),
        "[workspace]\n[package]\nname=\"trainer\"\nversion=\"9.0.0\"\n",
    )
    .unwrap();
    assert!(subset_load_error(fixture.path()).contains("subset_empty"));
}

#[test]
fn subset_static_closure_follows_root_dev_and_build_but_not_dependency_dev() {
    for root_table in ["dependencies", "build-dependencies", "dev-dependencies"] {
        let fixture = subset_fixture();
        let root = fixture.path();
        let trainer = std::fs::read_to_string(root.join("trainer/Cargo.toml"))
            .unwrap()
            .replace("[dependencies]", &format!("[{root_table}]"));
        std::fs::write(root.join("trainer/Cargo.toml"), trainer).unwrap();
        std::fs::write(root.join("core/a/Cargo.toml"), "[package]\nname=\"engine\"\nversion.workspace=true\n[build-dependencies]\nboard={path=\"../b\"}\n[dev-dependencies]\nunused={path=\"../c\"}\n").unwrap();
        std::fs::write(root.join("core/b/Cargo.toml"), "[package]\nname=\"board\"\nversion.workspace=true\n[dependencies]\nengine={path=\"../a\"}\n[dev-dependencies]\nignored.workspace=true\n").unwrap();
        assert_eq!(
            develop_release::version_files::VersionFiles::load(root)
                .unwrap()
                .current()
                .to_string(),
            "0.1.0"
        );
    }
}

#[test]
fn subset_dependency_path_cannot_escape_the_repo_or_cross_a_symlink() {
    let fixture = subset_fixture();
    let root = fixture.path();
    let trainer = std::fs::read_to_string(root.join("trainer/Cargo.toml")).unwrap();
    std::fs::write(
        root.join("trainer/Cargo.toml"),
        trainer.replace("../core/a", "../../escape"),
    )
    .unwrap();
    assert!(subset_load_error(root).contains("repo の外"));
    std::os::unix::fs::symlink(root.join("core/a"), root.join("alias")).unwrap();
    std::fs::write(
        root.join("trainer/Cargo.toml"),
        trainer.replace("../core/a", "../alias"),
    )
    .unwrap();
    assert!(subset_load_error(root).contains("symlink"));
}

#[test]
fn subset_conditioned_path_is_not_silently_treated_as_unconditional() {
    let fixture = subset_fixture();
    let path = fixture.path().join("trainer/Cargo.toml");
    let text = std::fs::read_to_string(&path)
        .unwrap()
        .replace("path=\"../core/a\"", "path=\"../core/a\",optional=true");
    std::fs::write(path, text).unwrap();
    let error = subset_load_error(fixture.path());
    assert!(error.contains("subset_dependency_unsupported"), "{error}");
}

#[test]
fn subset_release_commits_both_locks_and_preserves_unrelated_bytes() {
    let fixture = subset_fixture();
    let root = fixture.path();
    git(root, &["switch", "-q", "develop"]);
    let before = git(root, &["rev-parse", "HEAD"]);
    let original = |path: &str| std::fs::read_to_string(root.join(path)).unwrap();
    let main_manifest = original("core/Cargo.toml");
    let main_lock = original("core/Cargo.lock");
    let trainer_manifest = original("trainer/Cargo.toml");
    let subset_lock = original("trainer/Cargo.lock");
    let output = release(root);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let changed = released_files(root);
    assert_eq!(
        changed,
        ["core/Cargo.lock", "core/Cargo.toml", "trainer/Cargo.lock"]
    );
    for (path, expected) in [
        (
            "core/Cargo.toml",
            main_manifest.replace("version=\"0.1.0\"", "version=\"0.1.1\""),
        ),
        (
            "core/Cargo.lock",
            main_lock.replace("version=\"0.1.0\"", "version=\"0.1.1\""),
        ),
        (
            "trainer/Cargo.lock",
            subset_lock.replace("version=\"0.1.0\"", "version=\"0.1.1\""),
        ),
        ("trainer/Cargo.toml", trainer_manifest),
    ] {
        assert_eq!(
            std::fs::read_to_string(root.join(path)).unwrap(),
            expected,
            "{path}"
        );
        // Git's show strips trailing newlines through this helper, so compare the same boundary.
        assert_eq!(
            git(root, &["show", &format!("HEAD:{path}")]),
            expected.trim(),
            "{path}"
        );
    }
    assert_eq!(git(root, &["rev-parse", "HEAD^"]), before);
    assert_eq!(
        git(root, &["rev-parse", "main"]),
        git(root, &["rev-parse", "HEAD"])
    );
    assert_eq!(git(root, &["tag", "--points-at", "HEAD"]), "v0.1.1");
    assert_eq!(git(root, &["status", "--porcelain"]), "");
    assert_eq!(
        develop_release::version_files::VersionFiles::load(root)
            .unwrap()
            .current()
            .to_string(),
        "0.1.1"
    );
}

#[test]
fn subset_main_lock_cannot_be_a_symlink_to_another_file() {
    let fixture = subset_fixture();
    let root = fixture.path();
    let lock = root.join("core/Cargo.lock");
    let outside = root.parent().unwrap().join("outside.lock");
    std::fs::rename(&lock, &outside).unwrap();
    std::os::unix::fs::symlink(&outside, &lock).unwrap();
    let before = std::fs::read(&outside).unwrap();
    let error = subset_load_error(root);
    assert!(error.contains("symlink"), "{error}");
    assert_eq!(std::fs::read(outside).unwrap(), before);
}

#[test]
fn subset_commit_and_pushed_tag_check_their_own_static_closure_without_cargo() {
    use develop_release::version_files::{TagSource, VersionFiles};
    let fixture = subset_fixture();
    let root = fixture.path();
    let commit = git(root, &["rev-parse", "HEAD"]);
    git(root, &["tag", "v0.1.0"]);
    // The worktree has a different but internally consistent subset.
    let manifest = std::fs::read_to_string(root.join("trainer/Cargo.toml")).unwrap();
    std::fs::write(
        root.join("trainer/Cargo.toml"),
        manifest
            .replace("../core/a", "../core/c")
            .replace("engine={", "unused={"),
    )
    .unwrap();
    std::fs::write(root.join("trainer/Cargo.lock"), "version=3\n[[package]]\nname=\"trainer\"\nversion=\"9.0.0\"\n[[package]]\nname=\"unused\"\nversion=\"0.1.0\"\n").unwrap();
    git(root, &["add", "trainer"]);
    git(root, &["commit", "-qm", "different valid HEAD subset"]);
    let versions = VersionFiles::load_at(root, &commit)
        .unwrap_or_else(|error| panic!("commit subset must be checked: {error}"));
    assert_eq!(versions.current().to_string(), "0.1.0");
    assert_eq!(
        TagSource::at(root, &commit)
            .unwrap()
            .versions()
            .unwrap()
            .current(),
        versions.current()
    );
    let git_only = tempfile::Builder::new()
        .prefix("develop-meta-git-only-")
        .tempdir()
        .unwrap();
    let git_bin = Command::new("/bin/sh")
        .args(["-c", "command -v git"])
        .output()
        .unwrap();
    assert!(git_bin.status.success());
    std::os::unix::fs::symlink(
        String::from_utf8(git_bin.stdout).unwrap().trim(),
        git_only.path().join("git"),
    )
    .unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_check-release-version"));
    command.env("PATH", git_only.path());
    let output = check_pushed_with(root, &tag_line("v0.1.0", &commit), command);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("push v0.1.0"));
    assert!(!String::from_utf8_lossy(&output.stderr).contains("飛ばし"));
}

fn subset_release_rejects_entry(board: &str) {
    let fixture = subset_fixture();
    let root = fixture.path();
    git(root, &["switch", "-q", "develop"]);
    let path = root.join("trainer/Cargo.lock");
    let text = std::fs::read_to_string(&path)
        .unwrap()
        .replace("[[package]]\nname=\"board\"\nversion=\"0.1.0\"\n", board);
    std::fs::write(&path, text).unwrap();
    git(root, &["add", "trainer/Cargo.lock"]);
    git(root, &["commit", "-qm", "invalid subset"]);
    let paths = git(root, &["ls-files"]);
    let snapshot = || {
        paths
            .lines()
            .map(|path| std::fs::read(root.join(path)).unwrap())
            .collect::<Vec<_>>()
    };
    let before = snapshot();
    let refs = git(root, &["show-ref"]);
    let output = release(root);
    assert!(
        !output.status.success(),
        "invalid subset must stop the release"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("trainer/Cargo.lock"), "{stderr}");
    assert_eq!(snapshot(), before);
    assert_eq!(git(root, &["show-ref"]), refs);
    assert_eq!(git(root, &["status", "--porcelain"]), "");
}

#[test]
fn subset_release_rejects_missing_expected_package() {
    subset_release_rejects_entry("");
}

#[test]
fn subset_release_rejects_duplicate_expected_package() {
    subset_release_rejects_entry(
        "[[package]]\nname=\"board\"\nversion=\"0.1.0\"\n\n[[package]]\nname=\"board\"\nversion=\"0.1.0\"\n",
    );
}

#[test]
fn subset_release_rejects_old_expected_package() {
    subset_release_rejects_entry("[[package]]\nname=\"board\"\nversion=\"0.0.9\"\n");
}

#[test]
fn subset_declaration_cannot_alias_the_same_lock_with_dot_components() {
    let fixture = subset_fixture();
    declaration(
        fixture.path(),
        Some("develop"),
        &format!(
            r#"{SUBSET_ENTRIES},{{"path":"trainer/./Cargo.lock","kind":"cargo-lock-subset","manifest":"trainer/Cargo.toml"}}"#
        ),
    );
    let error = subset_load_error(fixture.path());
    assert!(error.contains("path"), "{error}");
}

#[test]
fn subset_workspace_root_with_missing_package_name_returns_a_diagnostic() {
    let fixture = subset_fixture();
    let path = fixture.path().join("core/Cargo.toml");
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(path, format!("{text}\n[package]\nversion.workspace=true\n")).unwrap();
    let error = subset_load_error(fixture.path());
    assert!(
        error.contains("core/Cargo.toml") && error.contains("package.name"),
        "{error}"
    );
}

#[test]
fn subset_commit_rejects_non_regular_blobs_even_when_their_bytes_are_valid() {
    use develop_release::version_files::VersionFiles;
    for path in [
        ".config/develop-tools.json",
        "core/Cargo.toml",
        "core/a/Cargo.toml",
        "trainer/Cargo.toml",
        "core/Cargo.lock",
        "trainer/Cargo.lock",
    ] {
        let fixture = subset_fixture();
        let root = fixture.path();
        let blob = git(root, &["hash-object", "-w", path]);
        // A symlink-mode blob can contain valid JSON/TOML bytes; parsing is not a mode check.
        git(
            root,
            &["update-index", "--cacheinfo", "120000", &blob, path],
        );
        git(root, &["commit", "-qm", "symlink-mode data"]);
        let bad = git(root, &["rev-parse", "HEAD"]);
        let error = VersionFiles::load_at(root, &bad)
            .err()
            .expect("symlink-mode data must be rejected");
        assert!(
            error.contains("source_path_invalid") && error.contains(path) && error.contains(&bad),
            "{path}: {error}"
        );
        assert!(error.contains("確認"), "next action missing: {error}");
        let output = check_pushed(root, &tag_line("v0.1.0", &bad));
        assert!(!output.status.success());
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(
            error.contains("source_path_invalid") && error.contains(path) && error.contains(&bad),
            "{path}: {error}"
        );
    }
}

#[test]
fn subset_sent_commit_mismatch_is_not_repaired_by_a_valid_later_head() {
    use develop_release::version_files::VersionFiles;
    let fixture = subset_fixture();
    let root = fixture.path();
    let path = root.join("trainer/Cargo.lock");
    let valid = std::fs::read_to_string(&path).unwrap();
    std::fs::write(
        &path,
        valid.replace(
            "name=\"board\"\nversion=\"0.1.0\"",
            "name=\"board\"\nversion=\"0.0.9\"",
        ),
    )
    .unwrap();
    git(root, &["add", "trainer/Cargo.lock"]);
    git(root, &["commit", "-qm", "old subset entry"]);
    let bad = git(root, &["rev-parse", "HEAD"]);
    std::fs::write(&path, valid).unwrap();
    git(root, &["commit", "-qam", "valid later HEAD"]);
    let error = VersionFiles::load_at(root, &bad)
        .err()
        .expect("bad commit must be rejected");
    assert!(error.contains("trainer/Cargo.lock"), "{error}");
    assert!(
        error.contains("subset_validation_failed")
            && error.contains(&bad)
            && error.contains("確認"),
        "diagnostic must include code, source and next action: {error}"
    );
    let output = check_pushed(root, &tag_line("v0.1.0", &bad));
    assert!(!output.status.success());
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(
        error.contains(&bad) && error.contains("trainer/Cargo.lock"),
        "{error}"
    );
    assert_eq!(git(root, &["status", "--porcelain"]), "");
}

#[test]
fn subset_pre_push_reads_each_workspace_member_blob_once() {
    let fixture = subset_fixture();
    let root = fixture.path();
    let commit = git(root, &["rev-parse", "HEAD"]);
    let tools = tempfile::Builder::new()
        .prefix("develop-meta-source-reads-")
        .tempdir()
        .unwrap();
    let log = tools.path().join("reads.log");
    let git_bin = Command::new("/bin/sh")
        .args(["-c", "command -v git"])
        .output()
        .unwrap();
    assert!(git_bin.status.success());
    let real_git = String::from_utf8(git_bin.stdout).unwrap();
    let wrapper = tools.path().join("git");
    std::fs::write(&wrapper, "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$SUBSET_READ_LOG\"\nexec \"$SUBSET_REAL_GIT\" \"$@\"\n").unwrap();
    std::fs::set_permissions(wrapper, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_check-release-version"));
    command
        .env("PATH", tools.path())
        .env("SUBSET_READ_LOG", &log)
        .env("SUBSET_REAL_GIT", real_git.trim());
    let output = check_pushed_with(root, &tag_line("v0.1.0", &commit), command);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let log = std::fs::read_to_string(log).unwrap();
    for member in [
        "core/a/Cargo.toml",
        "core/b/Cargo.toml",
        "core/c/Cargo.toml",
    ] {
        let read = format!("cat-file blob {commit}:{member}");
        assert_eq!(
            log.lines().filter(|line| *line == read).count(),
            1,
            "member read must be shared: {read}\n{log}"
        );
    }
}

#[test]
fn subset_commit_path_escape_is_not_rescued_by_the_worktree() {
    use develop_release::version_files::VersionFiles;
    let fixture = subset_fixture();
    let root = fixture.path();
    let path = root.join("trainer/Cargo.toml");
    let valid = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, valid.replace("../core/a", "../../escape")).unwrap();
    git(root, &["add", "trainer/Cargo.toml"]);
    git(root, &["commit", "-qm", "path escapes repo"]);
    let bad = git(root, &["rev-parse", "HEAD"]);
    std::fs::write(&path, valid).unwrap();
    let error = VersionFiles::load_at(root, &bad)
        .err()
        .expect("escaping commit must be rejected");
    assert!(
        error.contains("subset_validation_failed")
            && error.contains(&bad)
            && error.contains("repo の外")
            && error.contains("確認"),
        "{error}"
    );
    let output = check_pushed(root, &tag_line("v0.1.0", &bad));
    assert!(!output.status.success());
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(
        error.contains(&bad) && error.contains("repo の外"),
        "{error}"
    );
    assert!(!error.contains("飛ばし"));
}

#[test]
fn subset_worktree_does_not_skip_a_dangling_source_config() {
    let fixture = subset_fixture();
    let root = fixture.path();
    std::fs::create_dir(root.join(".cargo")).unwrap();
    std::os::unix::fs::symlink("missing-config", root.join(".cargo/config")).unwrap();
    let error = subset_load_error(root);
    assert!(
        error.contains("source_path_invalid")
            && error.contains("symlink")
            && error.contains("確認"),
        "{error}"
    );
}

#[test]
fn subset_parent_components_cannot_hide_a_symlink_in_either_source() {
    use develop_release::version_files::VersionFiles;
    let fixture = subset_fixture();
    let root = fixture.path();
    std::os::unix::fs::symlink("core", root.join("alias")).unwrap();
    let path = root.join("trainer/Cargo.toml");
    let valid = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, valid.replace("../core/a", "../alias/../core/a")).unwrap();
    let error = subset_load_error(root);
    assert!(
        error.contains("source_path_invalid") && error.contains("alias"),
        "{error}"
    );
    git(root, &["add", "alias", "trainer/Cargo.toml"]);
    git(
        root,
        &["commit", "-qm", "symlink hidden by parent component"],
    );
    let bad = git(root, &["rev-parse", "HEAD"]);
    std::fs::write(path, valid).unwrap();
    let error = VersionFiles::load_at(root, &bad)
        .err()
        .expect("commit symlink must not be erased");
    assert!(
        error.contains("source_path_invalid") && error.contains("alias") && error.contains(&bad),
        "{error}"
    );
}

#[test]
fn subset_cargo_parent_symlink_is_rejected_in_worktree_commit_and_pre_push() {
    use develop_release::version_files::VersionFiles;
    let fixture = subset_fixture();
    let root = fixture.path();
    std::fs::create_dir(root.join("conf")).unwrap();
    std::fs::write(
        root.join("conf/config.toml"),
        "[source.crates-io]\nreplace-with=\"shadow\"\n[source.shadow]\ndirectory=\"vendor\"\n",
    )
    .unwrap();
    std::os::unix::fs::symlink("conf", root.join(".cargo")).unwrap();
    let error = subset_load_error(root);
    assert!(
        error.contains("source_path_invalid") && error.contains(".cargo"),
        "{error}"
    );
    git(root, &["add", ".cargo", "conf"]);
    git(root, &["commit", "-qm", "symlink cargo parent"]);
    let bad = git(root, &["rev-parse", "HEAD"]);
    let error = VersionFiles::load_at(root, &bad)
        .err()
        .expect("commit cargo parent symlink must be rejected");
    assert!(
        error.contains("source_path_invalid") && error.contains(".cargo") && error.contains(&bad),
        "{error}"
    );
    std::fs::remove_file(root.join(".cargo")).unwrap();
    std::fs::create_dir(root.join(".cargo")).unwrap();
    let output = check_pushed(root, &tag_line("v0.1.0", &bad));
    assert!(!output.status.success());
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(
        error.contains("source_path_invalid")
            && error.contains(".cargo")
            && error.contains(&bad)
            && error.contains("確認"),
        "{error}"
    );
}

#[test]
fn plain_pre_push_keeps_the_pre_34_git_process_budget_and_output() {
    let fixture = plain_workspace_fixture();
    let root = fixture.path();
    git(root, &["tag", "v0.1.0"]);
    let commit = git(root, &["rev-parse", "HEAD"]);
    let tools = tempfile::Builder::new()
        .prefix("develop-meta-plain-git-budget-")
        .tempdir()
        .unwrap();
    let log = tools.path().join("git.log");
    let real_git = Command::new("/bin/sh")
        .args(["-c", "command -v git"])
        .output()
        .unwrap();
    assert!(real_git.status.success());
    let wrapper = tools.path().join("git");
    std::fs::write(&wrapper, "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$RELEASE_GIT_LOG\"\nexec \"$RELEASE_REAL_GIT\" \"$@\"\n").unwrap();
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_check-release-version"));
    command
        .env("PATH", tools.path())
        .env("RELEASE_GIT_LOG", &log)
        .env(
            "RELEASE_REAL_GIT",
            String::from_utf8(real_git.stdout).unwrap().trim(),
        );
    let output = check_pushed_with(root, &tag_line("v0.1.0", &commit), command);
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        output.stdout,
        b"check-release-version: OK (v0.1.0)\ncheck-release-version: OK (push v0.1.0)\n"
    );
    assert!(
        output.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let calls = std::fs::read_to_string(log).unwrap();
    assert!(
        calls.lines().count() <= 14,
        "plain pre-push exceeds the pre-3.4 budget: {}\n{calls}",
        calls.lines().count()
    );
    assert_eq!(git(root, &["status", "--porcelain"]), "");
    assert_eq!(git(root, &["rev-parse", "HEAD"]), commit);
}

fn plain_workspace_fixture() -> Fixture {
    let fixture = subset_fixture();
    let root = fixture.path();
    std::fs::write(root.join(".config/develop-tools.json"), r#"{"release":{"versionFiles":[{"path":"core/Cargo.toml","kind":"cargo-workspace"},{"path":"core/Cargo.lock","kind":"cargo-lock"}]}}"#).unwrap();
    git(root, &["commit", "-qam", "plain declaration"]);
    fixture
}

#[test]
fn plain_commit_retains_non_regular_blob_rejection_when_prefetching() {
    use develop_release::version_files::VersionFiles;
    for path in [
        ".config/develop-tools.json",
        "core/Cargo.toml",
        "core/Cargo.lock",
        "core/a/Cargo.toml",
    ] {
        let fixture = plain_workspace_fixture();
        let root = fixture.path();
        let blob = git(root, &["hash-object", "-w", path]);
        git(
            root,
            &["update-index", "--cacheinfo", "120000", &blob, path],
        );
        git(root, &["commit", "-qm", "plain symlink-mode data"]);
        let bad = git(root, &["rev-parse", "HEAD"]);
        let error = VersionFiles::load_at(root, &bad)
            .err()
            .expect("plain mode check must remain");
        assert!(
            error.contains("source_path_invalid") && error.contains(path) && error.contains(&bad),
            "{error}"
        );
        let output = check_pushed(root, &tag_line("v0.1.0", &bad));
        assert!(!output.status.success());
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(
            error.contains("source_path_invalid") && error.contains(path) && error.contains(&bad),
            "{error}"
        );
    }
}

#[test]
fn plain_commit_lock_is_not_replaced_with_a_repaired_head_during_prefetch() {
    use develop_release::version_files::VersionFiles;
    let fixture = plain_workspace_fixture();
    let root = fixture.path();
    let path = root.join("core/Cargo.lock");
    let valid = std::fs::read_to_string(&path).unwrap();
    std::fs::write(
        &path,
        valid.replace(
            "name=\"board\"\nversion=\"0.1.0\"",
            "name=\"board\"\nversion=\"0.0.9\"",
        ),
    )
    .unwrap();
    git(root, &["commit", "-qam", "bad plain lock"]);
    let bad = git(root, &["rev-parse", "HEAD"]);
    git(root, &["tag", "v0.1.0"]);
    std::fs::write(&path, valid).unwrap();
    git(root, &["commit", "-qam", "repaired later HEAD"]);
    let error = VersionFiles::load_at(root, &bad)
        .err()
        .expect("bad sent lock must remain bad");
    assert!(
        error.contains("core/Cargo.lock") && error.contains("0.0.9"),
        "{error}"
    );
    let output = check_pushed(root, &tag_line("v0.1.0", &bad));
    assert!(!output.status.success());
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(
        error.contains(&bad) && error.contains("core/Cargo.lock"),
        "{error}"
    );
    assert_eq!(git(root, &["status", "--porcelain"]), "");
}

#[test]
fn invalid_sent_path_is_rejected_before_any_version_blob_probe() {
    let fixture = plain_workspace_fixture();
    let root = fixture.path();
    let manifest = root.join(".config/develop-tools.json");
    let valid = std::fs::read_to_string(&manifest).unwrap();
    std::fs::write(
        &manifest,
        valid.replace("core/Cargo.toml", "core/../core/Cargo.toml"),
    )
    .unwrap();
    git(root, &["commit", "-qam", "invalid sent path"]);
    let bad = git(root, &["rev-parse", "HEAD"]);
    std::fs::write(&manifest, valid).unwrap();
    git(root, &["commit", "-qam", "valid later HEAD"]);
    let tools = tempfile::Builder::new()
        .prefix("develop-meta-invalid-path-probe-")
        .tempdir()
        .unwrap();
    let log = tools.path().join("git.log");
    let real_git = Command::new("/bin/sh")
        .args(["-c", "command -v git"])
        .output()
        .unwrap();
    assert!(real_git.status.success());
    let wrapper = tools.path().join("git");
    std::fs::write(&wrapper, "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$RELEASE_GIT_LOG\"\nexec \"$RELEASE_REAL_GIT\" \"$@\"\n").unwrap();
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_check-release-version"));
    command
        .env("PATH", tools.path())
        .env("RELEASE_GIT_LOG", &log)
        .env(
            "RELEASE_REAL_GIT",
            String::from_utf8(real_git.stdout).unwrap().trim(),
        );
    let output = check_pushed_with(root, &tag_line("v0.1.0", &bad), command);
    assert_eq!(output.status.code(), Some(1));
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(
        error.contains(&bad) && error.contains("不正な版 file path: core/../core/Cargo.toml"),
        "{error}"
    );
    let calls = std::fs::read_to_string(log).unwrap();
    assert!(
        !calls
            .lines()
            .any(|line| line.contains("-- core") || line.contains("cat-file --batch")),
        "invalid version path must be rejected before its read-only probes:\n{calls}"
    );
    assert_eq!(git(root, &["status", "--porcelain"]), "");
}

#[test]
fn pushed_tag_rejects_a_non_tree_config_parent_in_its_commit() {
    let mut accepted = Vec::new();
    for (kind, mode) in [
        ("symlink", "120000"),
        ("blob", "100644"),
        ("gitlink", "160000"),
    ] {
        let fixture = child_repo_fixture();
        let root = fixture.path();
        std::fs::write(
            root.join("Cargo.toml"),
            "[workspace.package]\nversion=\"1.2.3\"\n",
        )
        .unwrap();
        git(root, &["add", "Cargo.toml"]);
        // Keep a valid worktree declaration: only the sent commit has the bad parent.
        git(root, &["rm", "--cached", "-r", ".config"]);
        let object = if kind == "gitlink" {
            git(root, &["rev-parse", "HEAD"])
        } else {
            git(root, &["hash-object", "-w", "package.json"])
        };
        git(
            root,
            &[
                "update-index",
                "--add",
                "--cacheinfo",
                &format!("{mode},{object},.config"),
            ],
        );
        git(root, &["commit", "-qm", "non-tree declaration parent"]);
        let commit = git(root, &["rev-parse", "HEAD"]);
        assert!(git(root, &["ls-tree", &commit, "--", ".config"]).starts_with(mode));
        git(root, &["tag", "v1.2.3"]);
        let output = check_pushed(root, &tag_line("v1.2.3", &commit));
        if output.status.success() {
            accepted.push(kind);
            continue;
        }
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(
            error.contains("source_path_invalid")
                && error.contains(".config")
                && error.contains(&commit)
                && error.contains("確認"),
            "{kind}: {error}"
        );
    }
    assert!(
        accepted.is_empty(),
        "non-tree .config was accepted: {accepted:?}"
    );
}

#[test]
fn git_log_release_without_stamps_writes_the_version_section_and_notes() {
    let fixture = notes_fixture(None, None);
    let root = fixture.path();
    let changelog = "# Changelog\n\n> Older changes are in git history.\n\n## 2000-01\n\n### 1.2.3 (2000-01-01)\n\n- **Historical entry (2000-01-01/v1.2.3)**: Keep this entry.\n";
    std::fs::write(root.join("CHANGELOG.md"), changelog).unwrap();
    let path = root.join(".config/develop-tools.json");
    let mut manifest: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    manifest["release"]["changelog"] = "git-log".into();
    manifest["release"]["changelogStamp"] = false.into();
    manifest["release"]["notes"] =
        serde_json::json!({"mode": "changelog-additions", "language": "en"});
    std::fs::write(path, serde_json::to_string_pretty(&manifest).unwrap()).unwrap();
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "Enable Git log release"]);
    git(
        root,
        &["commit", "--allow-empty", "-qm", "Keep **literal** markup"],
    );

    let (output, _) = release_with(root, &["patch", "--no-ai"]);
    let annotation = assert_annotated_v124(root, &output);
    let updated = std::fs::read_to_string(root.join("CHANGELOG.md")).unwrap();
    assert!(updated.contains("### 1.2.4 ("), "{updated}");
    assert!(
        updated.contains("**Keep \\*\\*literal\\*\\* markup ("),
        "{updated}"
    );
    assert!(updated.contains("**Enable Git log release ("), "{updated}");
    assert!(
        updated.ends_with("## 2000-01\n\n### 1.2.3 (2000-01-01)\n\n- **Historical entry (2000-01-01/v1.2.3)**: Keep this entry.\n")
    );
    assert!(!updated.contains("**initial ("), "{updated}");
    assert!(!updated.contains("**🔖 v1.2.4 ("), "{updated}");
    assert!(!updated.contains("/⏳"), "{updated}");
    let findings = island_docs::records::inspect_changelog_with_style(
        updated.as_bytes(),
        island_docs::records::ChangelogStyle::GitLog(NotesLanguage::En),
    );
    assert!(findings.is_empty(), "{findings:?}");
    assert!(
        annotation.contains("Keep \\*\\*literal\\*\\* markup"),
        "{annotation}"
    );
    assert!(!annotation.contains("Historical entry"), "{annotation}");

    let read_notes = |args: &[&str]| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_release-notes"));
        develop_tools_core::strip_git_env(&mut command);
        let output = command.current_dir(root).args(args).output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    assert_eq!(read_notes(&["v1.2.4"]), annotation.trim());
    let end = git(root, &["rev-parse", "HEAD"]);
    assert_eq!(
        read_notes(&[
            "render", "--from", "v1.2.3", "--to", &end, "--tag", "v1.2.4", "--no-ai"
        ]),
        annotation.trim()
    );
    let mut check = Command::new(env!("CARGO_BIN_EXE_check-release-version"));
    develop_tools_core::strip_git_env(&mut check);
    let output = check.current_dir(root).output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("OK (v1.2.4)"));
}

#[test]
fn git_log_first_release_creates_changelog_and_annotates_without_notes_config() {
    let fixture = notes_fixture(None, None);
    let root = fixture.path();
    git(root, &["tag", "-d", "v1.2.3"]);
    let path = root.join(".config/develop-tools.json");
    let mut manifest: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    manifest["release"]["changelog"] = "git-log".into();
    std::fs::write(path, serde_json::to_string_pretty(&manifest).unwrap()).unwrap();
    git(root, &["rm", "CHANGELOG.md"]);
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "Set up release history"]);

    let (output, _) = release_with(root, &["patch"]);
    let annotation = assert_annotated_v124(root, &output);
    assert!(annotation.contains("**initial（"), "{annotation}");
    assert!(
        annotation.contains("**Set up release history（"),
        "{annotation}"
    );
    assert!(!annotation.contains("/compare/"), "{annotation}");
    assert_eq!(
        develop_release::release_notes::release_notes(root, "v1.2.4", None)
            .unwrap()
            .trim(),
        annotation.trim(),
    );
    let changelog = std::fs::read_to_string(root.join("CHANGELOG.md")).unwrap();
    assert!(changelog.starts_with("# Changelog\n\n>"), "{changelog}");
    assert!(changelog.contains("### 1.2.4 ("), "{changelog}");
}

#[test]
fn git_log_release_with_no_subjects_stops_before_writing() {
    let fixture = notes_fixture(None, None);
    let root = fixture.path();
    let path = root.join(".config/develop-tools.json");
    let mut manifest: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    manifest["release"]["changelog"] = "git-log".into();
    std::fs::write(path, serde_json::to_string_pretty(&manifest).unwrap()).unwrap();
    git(root, &["add", ".config/develop-tools.json"]);
    git(root, &["commit", "-qm", "Configure Git log releases"]);
    git(root, &["tag", "-d", "v1.2.3"]);
    git(root, &["tag", "v1.2.3"]);
    let before = git(root, &["rev-parse", "HEAD"]);
    let main = git(root, &["rev-parse", "main"]);
    let changelog = std::fs::read(root.join("CHANGELOG.md")).unwrap();

    let (output, _) = release_with(root, &["patch"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stderr).contains("section_empty"));
    assert_eq!(git(root, &["rev-parse", "HEAD"]), before);
    assert_eq!(git(root, &["rev-parse", "main"]), main);
    assert_eq!(git(root, &["tag", "--list"]), "v1.2.3");
    assert_eq!(std::fs::read(root.join("CHANGELOG.md")).unwrap(), changelog);
    assert!(git(root, &["status", "--porcelain"]).is_empty());
}
