//! `release check` の振る舞い。遠隔は手元の bare repo、GitHub Actions は偽の `gh`。
//!
//! 偽の `gh` が返す JSON は、実際の `gh run list --json` と `gh run view --json jobs` の出力から
//! field の名前と形を写している。`gh workflow run` は記録するだけで、本物の workflow は動かさない。

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::Mutex;

static TEST_LOCK: Mutex<()> = Mutex::new(());

struct Repo {
    _lock: std::sync::MutexGuard<'static, ()>,
    _temp: tempfile::TempDir,
    root: PathBuf,
    log: PathBuf,
    path: PathBuf,
    head: String,
}

const DECLARED: &str = r#"{"integrationBranch":"develop","platforms":["linux","macos"],"release":{"preflightWorkflow":"ci.yml"}}"#;

fn git(root: &Path, args: &[&str]) -> String {
    let output = develop_tools_core::git(root).args(args).output().unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn real_git() -> PathBuf {
    let output = Command::new("/bin/sh")
        .args(["-c", "command -v git"])
        .output()
        .unwrap();
    assert!(output.status.success());
    PathBuf::from(String::from_utf8(output.stdout).unwrap().trim())
}

fn write_executable(path: &Path, body: &str) {
    std::fs::write(path, body).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// mode ごとに、dispatch の前と後で `gh run list` の答えを変える。
/// 21 は同じ HEAD の以前の run、22 以降が dispatch の後に現れる run。
fn gh_script() -> &'static str {
    r#"#!/bin/sh
log=$RELEASE_CHECK_TEST_LOG
mode=$RELEASE_CHECK_TEST_GH_MODE
{
  printf 'gh'
  for arg in "$@"; do
    printf ' %s' "$arg"
  done
  printf '\n'
} >> "$log"

dispatched=0
lists=0
total_lists=0
while IFS= read -r line; do
  case "$line" in
    "gh workflow run "*) dispatched=1 ;;
    "gh run list "*)
      total_lists=$((total_lists + 1))
      [ "$dispatched" = 1 ] && lists=$((lists + 1))
      ;;
  esac
done < "$log"

commit=""
prev=""
for arg in "$@"; do
  [ "$prev" = "--commit" ] && commit=$arg
  prev=$arg
done

run() {
  if [ "$4" = "null" ]; then conclusion=null; else conclusion="\"$4\""; fi
  printf '{"conclusion":%s,"databaseId":%s,"event":"workflow_dispatch","headBranch":"%s","headSha":"%s","name":"%s","status":"%s","url":"https://github.com/o/r/actions/runs/%s"}' \
    "$conclusion" "$1" "${5:-develop}" "$commit" "$2" "$3" "$1"
}

case "$1 ${2-}" in
  "auth status")
    [ "$mode" = noauth ] && { echo "You are not logged into any GitHub hosts" >&2; exit 1; }
    exit 0
    ;;
  "workflow run")
    # dispatch の直後に別の手が統合先を進めた形。
    if [ "$mode" = moved ]; then
      next=$(git commit-tree "HEAD^{tree}" -p HEAD -m moved)
      git push -q origin "$next:refs/heads/develop"
    fi
    exit 0
    ;;
  "run view")
    if [ "$mode" = job-transient ] && [ "$lists" = 1 ]; then
      echo "temporary job lookup failure" >&2
      exit 1
    fi
    if [ "$mode" = mini ]; then
      printf '{"jobs":[{"databaseId":902,"name":"platform (linux)","status":"completed","conclusion":"success","url":"https://github.com/o/r/actions/runs/22/job/902"},{"databaseId":903,"name":"platform (macos)","status":"queued","conclusion":null,"url":"https://github.com/o/r/actions/runs/22/job/903"}]}\n'
      exit 0
    fi
    printf '{"jobs":[{"conclusion":"success","databaseId":901,"name":"prepare","status":"completed","url":"https://github.com/o/r/actions/runs/%s/job/901"},{"conclusion":"success","databaseId":902,"name":"ci / platform (linux)","status":"completed","url":"https://github.com/o/r/actions/runs/%s/job/902"},{"conclusion":"success","databaseId":903,"name":"ci / platform (macos)","status":"completed","url":"https://github.com/o/r/actions/runs/%s/job/903"}]}\n' "$3" "$3" "$3"
    exit 0
    ;;
  "run list") ;;
  *)
    echo "unexpected gh $*" >&2
    exit 2
    ;;
esac

case "$mode:$dispatched" in
  mini:0|job-transient:0) printf '[]\n' ;;
  mini:1|job-transient:1) printf '[%s]\n' "$(run 22 CI in_progress null)" ;;
  retry:0) printf '[%s]\n' "$(run 21 CI completed failure)" ;;
  retry:1) printf '[%s,%s]\n' "$(run 21 CI completed failure)" "$(run 22 CI completed success)" ;;
  regress:0) printf '[%s]\n' "$(run 21 CI completed success)" ;;
  regress:1) printf '[%s,%s]\n' "$(run 21 CI completed success)" "$(run 22 CI completed failure)" ;;
  late:0) printf '[%s]\n' "$(run 21 CI completed failure)" ;;
  late:1)
    case "$lists" in
      1) printf '[%s]\n' "$(run 21 CI completed failure)" ;;
      2) printf '[%s,%s]\n' "$(run 21 CI completed failure)" "$(run 22 CI in_progress null)" ;;
      *) printf '[%s,%s]\n' "$(run 21 CI completed failure)" "$(run 22 CI completed success)" ;;
    esac
    ;;
  existing-pending:*)
    if [ "$total_lists" -lt 3 ]; then
      printf '[%s]\n' "$(run 21 CI in_progress null)"
    else
      printf '[%s]\n' "$(run 21 CI completed success)"
    fi
    ;;
  existing-two:*) printf '[%s,%s]\n' "$(run 22 CI completed success)" "$(run 21 CI completed success)" ;;
  latest-failure:0) printf '[%s,%s]\n' "$(run 21 CI completed success)" "$(run 22 CI completed failure)" ;;
  latest-failure:1) printf '[%s,%s,%s]\n' "$(run 21 CI completed success)" "$(run 23 CI completed success)" "$(run 22 CI completed failure)" ;;
  moved-resume:*)
    if [ "$total_lists" = 2 ]; then
      next=$(git commit-tree "HEAD^{tree}" -p HEAD -m moved)
      git push -q origin "$next:refs/heads/develop"
    fi
    printf '[%s]\n' "$(run 21 CI completed success)"
    ;;
  dispatched-changed:0) printf '[]\n' ;;
  dispatched-changed:1)
    if [ "$lists" = 1 ]; then
      printf '[%s]\n' "$(run 22 CI in_progress null)"
    else
      printf '[%s]\n' "$(run 23 CI completed success)"
    fi
    ;;
  existing-changed:*)
    if [ "$total_lists" = 1 ]; then
      printf '[%s]\n' "$(run 21 CI in_progress null)"
    else
      printf '[%s]\n' "$(run 22 CI completed success)"
    fi
    ;;
  cancelled:0) printf '[%s]\n' "$(run 21 CI completed cancelled)" ;;
  cancelled:1) printf '[%s,%s]\n' "$(run 21 CI completed cancelled)" "$(run 22 CI completed success)" ;;
  never:*) printf '[%s]\n' "$(run 21 CI completed failure)" ;;
  two:0) printf '[]\n' ;;
  main:0) printf '[]\n' ;;
  main:1) printf '[%s,%s]\n' "$(run 22 CI completed success)" "$(run 23 CI completed success main)" ;;
  moved:*) printf '[]\n' ;;
  two:1) printf '[%s,%s]\n' "$(run 22 CI completed success)" "$(run 23 CI completed success)" ;;
  *)
    echo "unknown mode $mode" >&2
    exit 2
    ;;
esac
"#
}

fn setup(manifest: &str) -> Repo {
    let _lock = TEST_LOCK.lock().unwrap_or_else(|err| err.into_inner());
    let temp = tempfile::tempdir().unwrap();
    let bare = temp.path().join("bare.git");
    let root = temp.path().join("repo");
    std::fs::create_dir_all(&root).unwrap();
    git(
        temp.path(),
        &["init", "--bare", "-q", "-b", "main", bare.to_str().unwrap()],
    );
    git(&root, &["init", "-q", "-b", "main"]);
    git(&root, &["config", "user.name", "Test"]);
    git(&root, &["config", "user.email", "test@example.com"]);
    git(&root, &["config", "commit.gpgsign", "false"]);
    std::fs::create_dir_all(root.join(".config")).unwrap();
    std::fs::write(
        root.join(".config/develop-tools.json"),
        format!("{manifest}\n"),
    )
    .unwrap();
    git(&root, &["add", "."]);
    git(&root, &["commit", "-qm", "base"]);
    git(&root, &["remote", "add", "origin", bare.to_str().unwrap()]);
    git(&root, &["checkout", "-q", "-b", "develop"]);
    git(&root, &["push", "-q", "origin", "main", "develop"]);
    let head = git(&root, &["rev-parse", "HEAD"]);

    let log = temp.path().join("gh.log");
    std::fs::write(&log, "").unwrap();
    let path = temp.path().join("fake-bin");
    std::fs::create_dir_all(&path).unwrap();
    write_executable(
        &path.join("git"),
        &format!("#!/bin/sh\nexec '{}' \"$@\"\n", real_git().display()),
    );
    write_executable(&path.join("gh"), gh_script());
    Repo {
        _lock,
        _temp: temp,
        root,
        log,
        path,
        head,
    }
}

fn run_check(repo: &Repo, mode: &str) -> Output {
    run_cli(repo, mode, "check")
}

fn run_cli(repo: &Repo, mode: &str, action: &str) -> Output {
    release_command(repo, mode, action).output().unwrap()
}

fn release_command(repo: &Repo, mode: &str, action: &str) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_release"));
    develop_tools_core::strip_git_env(&mut command);
    command
        .arg(action)
        .current_dir(&repo.root)
        .env("DEVELOP_RELEASE_TEST_FAST_POLL", "1")
        .env("PATH", &repo.path)
        .env("HOME", home(repo))
        .env_remove("XDG_CONFIG_HOME")
        .env("RELEASE_CHECK_TEST_LOG", &repo.log)
        .env("RELEASE_CHECK_TEST_GH_MODE", mode)
        .env("GIT_DIR", "/nowhere/.git")
        .env("GIT_WORK_TREE", "/nowhere");
    command
}

/// 環境側の設定を置く HOME。利用者の本物の設定を読まないよう、test ごとに分ける。
fn home(repo: &Repo) -> PathBuf {
    repo.root.parent().unwrap().join("home")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn log_lines(repo: &Repo) -> Vec<String> {
    std::fs::read_to_string(&repo.log)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect()
}

struct EnvGuard {
    keys: Vec<(&'static str, Option<std::ffi::OsString>)>,
}

impl EnvGuard {
    fn set(pairs: &[(&'static str, &std::ffi::OsStr)]) -> Self {
        let keys = pairs
            .iter()
            .map(|(key, _)| (*key, std::env::var_os(key)))
            .collect();
        for (key, value) in pairs {
            // SAFETY: setup が `TEST_LOCK` を保持しているので、この file の他 test は
            // 環境変数を読まない。この thread だけが書き換える。
            unsafe { std::env::set_var(key, value) }
        }
        Self { keys }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        for (key, value) in &self.keys {
            unsafe {
                match value {
                    Some(value) => std::env::set_var(key, value),
                    None => std::env::remove_var(key),
                }
            }
        }
    }
}

fn run_with_clock(mode: &str) -> (Result<(), String>, std::time::Duration, Repo) {
    run_repo_with_clock(setup(DECLARED), mode)
}

fn run_repo_with_clock(repo: Repo, mode: &str) -> (Result<(), String>, std::time::Duration, Repo) {
    let path = repo.path.clone();
    let _env = EnvGuard::set(&[
        ("PATH", path.as_os_str()),
        ("GIT_DIR", std::ffi::OsStr::new("/nowhere/.git")),
        ("GIT_WORK_TREE", std::ffi::OsStr::new("/nowhere")),
        ("RELEASE_CHECK_TEST_LOG", repo.log.as_os_str()),
        ("RELEASE_CHECK_TEST_GH_MODE", std::ffi::OsStr::new(mode)),
    ]);
    let slept = std::cell::Cell::new(std::time::Duration::ZERO);
    let now = std::cell::Cell::new(std::time::Duration::ZERO);
    let result = develop_release::preflight::run_release_check(
        &repo.root,
        || now.get(),
        |step| {
            slept.set(slept.get() + step);
            now.set(now.get() + step);
        },
    );
    (result, slept.get(), repo)
}

#[test]
fn release_check_judges_only_the_run_it_dispatched_after_a_failed_run_on_the_same_head() {
    let repo = setup(DECLARED);
    let output = run_check(&repo, "retry");
    let stdout = text(&output.stdout);
    assert!(output.status.success(), "{}", text(&output.stderr));
    assert!(stdout.contains("#22"), "{stdout}");
    assert!(stdout.contains("ci / platform (macos)"), "{stdout}");

    let lines = log_lines(&repo);
    let dispatch = lines
        .iter()
        .position(|line| line == "gh workflow run ci.yml --ref develop")
        .unwrap_or_else(|| panic!("{lines:?}"));
    let first_list = lines
        .iter()
        .position(|line| line.starts_with("gh run list "))
        .unwrap();
    assert!(first_list < dispatch, "記録は dispatch の前: {lines:?}");
    let list = &lines[first_list];
    for part in [
        "--workflow ci.yml",
        "--event workflow_dispatch",
        "--branch develop",
        &format!("--commit {}", repo.head),
    ] {
        assert!(list.contains(part), "{list}");
    }
    assert!(
        lines.contains(&"gh run view 22 --json jobs".to_owned()),
        "{lines:?}"
    );
    assert_eq!(
        lines
            .iter()
            .filter(|line| line.starts_with("gh workflow run"))
            .count(),
        1
    );
}

#[test]
fn release_check_reuses_a_successful_run_without_dispatching() {
    let (result, _slept, repo) = run_with_clock("regress");
    assert!(result.is_ok(), "{result:?}");
    let lines = log_lines(&repo);
    assert!(
        lines
            .iter()
            .any(|line| line == "gh run view 21 --json jobs"),
        "{lines:?}"
    );
    assert!(
        !lines.iter().any(|line| line.starts_with("gh workflow run")),
        "{lines:?}"
    );
}

#[test]
fn release_check_waits_for_an_existing_run_without_dispatching() {
    let (result, slept, repo) = run_with_clock("existing-pending");
    assert!(result.is_ok(), "{result:?}");
    assert!(slept > std::time::Duration::ZERO);
    let lines = log_lines(&repo);
    assert!(
        lines
            .iter()
            .any(|line| line == "gh run view 21 --json jobs"),
        "{lines:?}"
    );
    assert!(
        !lines.iter().any(|line| line.starts_with("gh workflow run")),
        "{lines:?}"
    );
}

#[test]
fn release_check_reuses_the_latest_of_two_successful_runs() {
    let (result, _slept, repo) = run_with_clock("existing-two");
    assert!(result.is_ok(), "{result:?}");
    let lines = log_lines(&repo);
    assert!(
        lines
            .iter()
            .any(|line| line == "gh run view 22 --json jobs"),
        "{lines:?}"
    );
    assert!(!lines.iter().any(|line| line == "gh run view 21 --json jobs"
        || line.starts_with("gh workflow run")), "{lines:?}");
}

#[test]
fn release_check_dispatches_again_when_the_latest_run_failed_after_a_success() {
    let (result, _slept, repo) = run_with_clock("latest-failure");
    assert!(result.is_ok(), "{result:?}");
    let lines = log_lines(&repo);
    assert_eq!(
        lines
            .iter()
            .filter(|line| line.starts_with("gh workflow run"))
            .count(),
        1,
        "{lines:?}"
    );
    assert!(
        lines
            .iter()
            .any(|line| line == "gh run view 23 --json jobs"),
        "{lines:?}"
    );
}

#[test]
fn release_check_stops_when_the_branch_moves_while_resuming() {
    let (result, _slept, repo) = run_with_clock("moved-resume");
    let err = result.expect_err("統合先が動いたら成功を採用しない");
    assert!(err.contains("動きました"), "{err}");
    let lines = log_lines(&repo);
    assert!(
        !lines
            .iter()
            .any(|line| line.starts_with("gh workflow run") || line.starts_with("gh run view")),
        "{lines:?}"
    );
}

#[test]
fn release_check_does_not_switch_run_ids_after_dispatch() {
    let (result, _slept, repo) = run_with_clock("dispatched-changed");
    let err = result.expect_err("先に見えた run を別の ID にすり替えない");
    assert!(
        err.contains("特定できません") && err.contains("#22") && err.contains("#23"),
        "{err}"
    );
    let lines = log_lines(&repo);
    assert!(
        !lines.iter().any(|line| line.starts_with("gh run view")),
        "{lines:?}"
    );
}

#[test]
fn release_check_does_not_switch_to_a_different_run_while_resuming() {
    let (result, slept, repo) = run_with_clock("existing-changed");
    let err = result.expect_err("再開時は別の run にすり替えない");
    assert!(
        err.contains("特定できません") && err.contains("#21") && err.contains("#22"),
        "{err}"
    );
    assert_eq!(slept, std::time::Duration::ZERO);
    let lines = log_lines(&repo);
    assert!(
        !lines.iter().any(|line| line.starts_with("gh workflow run")),
        "{lines:?}"
    );
}

#[test]
fn release_check_dispatches_again_when_the_only_run_was_cancelled() {
    let (result, _slept, repo) = run_with_clock("cancelled");
    assert!(result.is_ok(), "{result:?}");
    let lines = log_lines(&repo);
    assert_eq!(
        lines
            .iter()
            .filter(|line| line.starts_with("gh workflow run"))
            .count(),
        1,
        "{lines:?}"
    );
    assert!(
        lines
            .iter()
            .any(|line| line == "gh run view 22 --json jobs"),
        "{lines:?}"
    );
}

#[test]
fn release_check_does_not_dispatch_when_head_is_not_on_origin() {
    let repo = setup(DECLARED);
    std::fs::write(repo.root.join("local.txt"), "local\n").unwrap();
    git(&repo.root, &["add", "local.txt"]);
    git(&repo.root, &["commit", "-qm", "local"]);
    let output = run_check(&repo, "retry");
    let stderr = text(&output.stderr);
    assert!(!output.status.success());
    assert!(stderr.contains("origin に届いていません"), "{stderr}");
    assert!(stderr.contains("push"), "{stderr}");
    assert!(
        !log_lines(&repo)
            .iter()
            .any(|line| line.starts_with("gh workflow run")),
        "{:?}",
        log_lines(&repo)
    );
}

#[test]
fn release_check_fails_without_a_preflight_workflow() {
    let repo = setup(r#"{"integrationBranch":"develop"}"#);
    let output = run_check(&repo, "retry");
    let stderr = text(&output.stderr);
    assert!(!output.status.success());
    assert!(stderr.contains("release.preflightWorkflow"), "{stderr}");
    assert!(log_lines(&repo).is_empty(), "{:?}", log_lines(&repo));
}

#[test]
fn release_check_works_without_version_files() {
    // 版の file を宣言しない repo でも確認だけはできる。
    let repo = setup(
        r#"{"integrationBranch":"develop","release":{"preflightWorkflow":"platform-check.yml"}}"#,
    );
    assert!(develop_release::version_files::VersionFiles::load(&repo.root).is_err());
    let output = run_check(&repo, "retry");
    assert!(output.status.success(), "{}", text(&output.stderr));
    let lines = log_lines(&repo);
    let dispatch = lines
        .iter()
        .position(|line| line == "gh workflow run platform-check.yml --ref develop")
        .expect("workflow dispatch");
    assert_eq!(
        lines[dispatch + 1..]
            .iter()
            .filter(|line| line.starts_with("gh run list "))
            .count(),
        2,
        "{lines:?}"
    );
}

#[test]
fn release_check_waits_for_the_dispatched_run_to_appear_and_finish() {
    let (result, slept, _repo) = run_with_clock("late");
    assert!(result.is_ok(), "{:?}", result.err());
    assert!(slept > std::time::Duration::ZERO);
    assert!(slept < develop_release::ci_runs::CI_WAIT);
}

#[test]
fn release_check_uses_the_release_push_wait_budget_when_no_new_run_appears() {
    let (result, slept, repo) = run_with_clock("never");
    let err = result.expect_err("新しい run が現れなければ失敗する");
    assert!(err.contains("run が無い"), "{err}");
    assert_eq!(slept, develop_release::push::CI_WAIT);
    assert!(
        !log_lines(&repo)
            .iter()
            .any(|line| line.starts_with("gh run view")),
        "以前の run を判定に使わない"
    );
}

#[test]
fn release_check_refuses_to_guess_when_two_new_runs_appear() {
    let repo = setup(DECLARED);
    let output = run_check(&repo, "two");
    let stderr = text(&output.stderr);
    assert!(!output.status.success());
    assert!(stderr.contains("特定できません"), "{stderr}");
}

#[test]
fn release_check_ignores_a_dispatch_of_the_same_sha_on_main() {
    let repo = setup(DECLARED);
    let output = run_check(&repo, "main");
    let stdout = text(&output.stdout);
    assert!(output.status.success(), "{}", text(&output.stderr));
    assert!(stdout.contains("#22"), "{stdout}");
    assert!(!stdout.contains("#23"), "{stdout}");
}

#[test]
fn release_check_stops_without_waiting_when_the_branch_moves_during_dispatch() {
    let (result, slept, repo) = run_with_clock("moved");
    let err = result.expect_err("統合先が動いたら止める");
    assert!(err.contains("動いた"), "{err}");
    assert!(err.contains("release check をやり直して"), "{err}");
    assert_eq!(slept, std::time::Duration::ZERO, "run が無いまま待たない");
    let lines = log_lines(&repo);
    let dispatch = lines
        .iter()
        .position(|line| line.starts_with("gh workflow run"))
        .unwrap_or_else(|| panic!("{lines:?}"));
    assert!(
        !lines[dispatch..]
            .iter()
            .any(|line| line.starts_with("gh run list")),
        "{lines:?}"
    );
}

#[test]
fn release_check_does_not_dispatch_without_gh_auth() {
    let repo = setup(DECLARED);
    let output = run_check(&repo, "noauth");
    let stderr = text(&output.stderr);
    assert!(!output.status.success());
    assert!(stderr.contains("gh の認証ができない"), "{stderr}");
    assert!(
        !log_lines(&repo)
            .iter()
            .any(|line| line.starts_with("gh workflow run") || line.starts_with("gh run list")),
        "{:?}",
        log_lines(&repo)
    );
}

const AI_DECLARED: &str = r#"{"integrationBranch":"develop","release":{"preflightWorkflow":"ci.yml","notes":{"mode":"ai","fallback":"changelog-additions","audience":"public"}}}"#;

#[test]
fn release_check_reports_missing_llm_settings_for_an_ai_repo() {
    let repo = setup(AI_DECLARED);
    let output = run_check(&repo, "retry");
    let stdout = text(&output.stdout);
    assert!(output.status.success(), "{}", text(&output.stderr));
    assert!(
        stdout.contains(".config/develop-tools/llm.json"),
        "{stdout}"
    );
    assert!(stdout.contains("無し"), "{stdout}");
    assert!(stdout.contains("bin/install-tools"), "{stdout}");
}

#[test]
fn release_check_reports_each_llm_settings_field_for_an_ai_repo() {
    let repo = setup(AI_DECLARED);
    let settings = home(&repo).join(".config/develop-tools/llm.json");
    std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
    std::fs::write(
        &settings,
        r#"{"anthropic_api_key_ref":"op://vault/item/field","forbidden_terms":["司令塔"],"usage_ledger":"/state/usage.jsonl"}"#,
    )
    .unwrap();
    let output = run_check(&repo, "retry");
    let stdout = text(&output.stdout);
    assert!(output.status.success(), "{}", text(&output.stderr));
    let field = |name: &str| {
        stdout
            .lines()
            .find(|line| line.contains(name))
            .unwrap_or_else(|| panic!("{name}: {stdout}"))
            .to_owned()
    };
    assert!(field("anthropic_api_key_ref").contains("有り"), "{stdout}");
    assert!(field("forbidden_terms").contains("有り"), "{stdout}");
    assert!(field("internal_names").contains("無し"), "{stdout}");
    assert!(field("usage_ledger").contains("有り"), "{stdout}");
    assert!(stdout.contains("bin/install-tools"), "{stdout}");
    assert!(
        !stdout.contains("op://vault"),
        "鍵の参照の値は出さない: {stdout}"
    );
}

/// 欄の無い古い設定では台帳に書けず送らないので、欠けた欄として報告する。
#[test]
fn release_check_reports_a_settings_file_without_usage_ledger_as_incomplete() {
    let repo = setup(AI_DECLARED);
    let settings = home(&repo).join(".config/develop-tools/llm.json");
    std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
    std::fs::write(
        &settings,
        r#"{"anthropic_api_key_ref":"op://vault/item/field","forbidden_terms":["司令塔"],"internal_names":["inner"]}"#,
    )
    .unwrap();
    let output = run_check(&repo, "retry");
    let stdout = text(&output.stdout);
    assert!(output.status.success(), "{}", text(&output.stderr));
    let ledger = stdout
        .lines()
        .find(|line| line.contains("usage_ledger"))
        .unwrap_or_else(|| panic!("{stdout}"));
    assert!(ledger.contains("無し"), "{stdout}");
    assert!(stdout.contains("bin/install-tools"), "{stdout}");
}

#[test]
fn release_check_does_not_report_llm_settings_without_ai_notes() {
    let repo = setup(DECLARED);
    let output = run_check(&repo, "retry");
    let stdout = text(&output.stdout);
    assert!(output.status.success(), "{}", text(&output.stderr));
    assert!(!stdout.contains("llm.json"), "{stdout}");
}

#[test]
fn release_check_refuses_an_ai_declaration_without_audience() {
    let repo = setup(
        r#"{"integrationBranch":"develop","release":{"preflightWorkflow":"ci.yml","notes":{"mode":"ai","fallback":"changelog-additions"}}}"#,
    );
    let output = run_check(&repo, "retry");
    let stderr = text(&output.stderr);
    assert!(!output.status.success());
    assert!(stderr.contains("release.notes.audience"), "{stderr}");
    assert!(log_lines(&repo).is_empty(), "{:?}", log_lines(&repo));
}

const MINI_ONLY: &str = r#"{"integrationBranch":"develop","platforms":["macos"],"release":{"preflightWorkflow":"ci.yml","macosPreflight":"mini-only","versionFiles":[{"path":"package.json","kind":"package-json"}]}}"#;

#[test]
fn mini_only_checks_the_committed_sha_without_dispatch() {
    let repo = setup(MINI_ONLY);
    use_github_origin(&repo);
    write_mini_result(&repo, 0);
    std::fs::write(
        repo.root.join(".config/develop-tools.json"),
        MINI_ONLY.replace("mini-only", "github"),
    )
    .unwrap();
    let output = run_check(&repo, "noauth");
    assert!(output.status.success(), "{}", text(&output.stderr));
    let calls = log_lines(&repo);
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert!(calls[0].starts_with("ssh ") && calls[0].contains(&repo.head));
}

#[test]
fn mini_separates_candidate_failure_from_ssh_failure_and_invalid_results() {
    let repo = setup(&MINI_ONLY.replace("mini-only", "mini"));
    use_github_origin(&repo);
    for (remote_exit, expected_exit) in [(1, 1), (255, 75), (75, 75), (0, 0), (42, 2)] {
        write_mini_result(&repo, remote_exit);
        let output = run_check(&repo, "noauth");
        assert_eq!(
            output.status.code(),
            Some(expected_exit),
            "SSH exit {remote_exit}: {}",
            text(&output.stderr)
        );
    }
}

#[test]
fn mini_only_bump_refuses_a_success_for_another_full_sha() {
    let mut repo = mini_versioned_repo(MINI_ONLY);
    write_mini_result(&repo, 0);
    let checked = run_check(&repo, "noauth");
    assert!(checked.status.success(), "{}", text(&checked.stderr));
    git(
        &repo.root,
        &["commit", "--allow-empty", "-qm", "move develop"],
    );
    repo.head = git(&repo.root, &["rev-parse", "HEAD"]);
    assert_bump_stopped(&repo, 2);
    git(&repo.root, &["push", "-q", "origin", "develop"]);
    let checked = run_check(&repo, "noauth");
    assert!(checked.status.success(), "{}", text(&checked.stderr));
    let bumped = run_cli(&repo, "noauth", "patch");
    assert!(bumped.status.success(), "{}", text(&bumped.stderr));
    assert_eq!(
        git(&repo.root, &["rev-parse", "refs/tags/v1.2.4^"]),
        repo.head
    );
}

#[test]
fn mini_checked_release_does_not_tag_a_hook_modified_tree() {
    let repo = mini_versioned_repo(&MINI_ONLY.replace("mini-only", "mini"));
    write_mini_result(&repo, 0);
    let checked = run_check(&repo, "noauth");
    assert!(checked.status.success(), "{}", text(&checked.stderr));
    write_executable(
        &repo.root.join(".git/hooks/pre-commit"),
        "#!/bin/sh\nprintf 'from hook\\n' > unexpected-file\nexec git add unexpected-file\n",
    );
    let output = run_cli(&repo, "noauth", "patch");
    assert_eq!(output.status.code(), Some(2), "{}", text(&output.stderr));
    assert!(git(&repo.root, &["tag", "--list"]).is_empty());
    assert_eq!(git(&repo.root, &["rev-parse", "main"]), repo.head);
}

#[test]
fn mini_release_attempt_releases_its_sha_lock_after_sigkill() {
    let repo = mini_versioned_repo(&MINI_ONLY.replace("mini-only", "mini"));
    write_mini_result(&repo, 0);
    let first = run_check(&repo, "noauth");
    assert!(first.status.success(), "{}", text(&first.stderr));

    let ready = repo.path.join("ready");
    let finish = repo.path.join("finish");
    let stopped = repo.path.join("stopped");
    write_executable(
        &repo.path.join("ssh"),
        r#"#!/bin/sh
/bin/cat >/dev/null
: > "$READY"
i=0
while [ ! -e "$FINISH" ] && [ "$i" -lt 200 ]; do
  /bin/sleep 0.02
  i=$((i + 1))
done
: > "$STOPPED"
"#,
    );
    let mut check = release_command(&repo, "noauth", "check")
        .env("READY", &ready)
        .env("FINISH", &finish)
        .env("STOPPED", &stopped)
        .spawn()
        .unwrap();
    wait_for(&ready);
    let contested = run_check(&repo, "noauth");
    check.kill().unwrap();
    check.wait().unwrap();
    std::fs::write(&finish, "").unwrap();
    wait_for(&stopped);
    assert_eq!(
        contested.status.code(),
        Some(75),
        "{}",
        text(&contested.stderr)
    );

    // A killed attempt is newer than the prior success and must prevent the bump.
    assert_bump_stopped(&repo, 2);
    write_mini_result(&repo, 0);
    let retry = run_check(&repo, "noauth");
    assert!(retry.status.success(), "{}", text(&retry.stderr));
    let bumped = run_cli(&repo, "noauth", "patch");
    assert!(bumped.status.success(), "{}", text(&bumped.stderr));
}

fn wait_for(path: &Path) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !path.is_file() {
        assert!(std::time::Instant::now() < deadline, "{}", path.display());
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

fn mini_versioned_repo(manifest: &str) -> Repo {
    let mut repo = setup(manifest);
    use_github_origin(&repo);
    std::fs::write(repo.root.join("package.json"), r#"{"version":"1.2.3"}"#).unwrap();
    git(&repo.root, &["add", "package.json"]);
    git(&repo.root, &["commit", "-qm", "declare version"]);
    git(&repo.root, &["branch", "-f", "main"]);
    git(&repo.root, &["push", "-q", "origin", "main", "develop"]);
    repo.head = git(&repo.root, &["rev-parse", "HEAD"]);
    repo
}

fn assert_bump_stopped(repo: &Repo, expected_exit: i32) {
    let output = run_cli(repo, "noauth", "patch");
    assert_eq!(
        output.status.code(),
        Some(expected_exit),
        "{}",
        text(&output.stderr)
    );
    assert_eq!(git(&repo.root, &["rev-parse", "HEAD"]), repo.head);
    assert!(git(&repo.root, &["tag", "--list"]).is_empty());
    assert!(
        std::fs::read_to_string(repo.root.join("package.json"))
            .unwrap()
            .contains("1.2.3")
    );
}

fn use_github_origin(repo: &Repo) {
    let bare = git(&repo.root, &["remote", "get-url", "origin"]);
    git(
        &repo.root,
        &[
            "config",
            &format!("url.{bare}.insteadOf"),
            "https://github.com/o/r",
        ],
    );
    git(
        &repo.root,
        &["remote", "set-url", "origin", "https://github.com/o/r"],
    );
}

fn write_mini_result(repo: &Repo, code: u8) {
    if code == 0 || code == 1 {
        let script = r#"#!/bin/sh
for last do :; done
/bin/cat >/dev/null
sha=${last##* }
printf 'ssh %s\n' "$*" >> "$RELEASE_CHECK_TEST_LOG"
printf '{"repo":"o/r","sha":"%s","os":"macos","arch":"arm64","target":"aarch64-apple-darwin","cargo_flags":{"CARGO_ENCODED_RUSTFLAGS":"","RUSTFLAGS":"","CARGO_ENCODED_RUSTDOCFLAGS":"","RUSTDOCFLAGS":""},"stages":[
{"workspace":".","name":"clippy","exit":0,"count":1,"seconds":5},
{"workspace":".","name":"build","exit":0,"count":1,"seconds":6},
{"workspace":".","name":"nextest","exit":%s,"count":10,"seconds":1}%s]}' "$sha" @EXIT@ '@DOC@'
exit @EXIT@
"#;
        let doc = r#",{"workspace":".","name":"doc","exit":0,"count":2,"seconds":1}"#;
        write_executable(
            &repo.path.join("ssh"),
            &script
                .replace("@EXIT@", &code.to_string())
                .replace("@DOC@", if code == 0 { doc } else { "" }),
        );
    } else {
        write_executable(
            &repo.path.join("ssh"),
            &format!("#!/bin/sh\n/bin/cat >/dev/null\nexit {code}\n"),
        );
    }
}

#[test]
fn mini_preflight_retries_a_transient_job_lookup_during_the_wait() {
    let repo = setup(&DECLARED.replace(
        r#""preflightWorkflow":"ci.yml""#,
        r#""preflightWorkflow":"ci.yml","macosPreflight":"mini""#,
    ));
    use_github_origin(&repo);
    write_mini_result(&repo, 0);
    let (result, slept, repo) = run_repo_with_clock(repo, "job-transient");
    assert!(result.is_ok(), "{:?}", result.err());
    assert_eq!(slept, 2 * develop_release::push::POLL_INTERVAL);
    assert_eq!(
        log_lines(&repo)
            .iter()
            .filter(|line| line.as_str() == "gh run view 22 --json jobs")
            .count(),
        4,
    );
}

#[test]
fn mini_preflight_requires_ssh_success_even_when_github_is_green() {
    let repo = setup(&DECLARED.replace(
        r#""preflightWorkflow":"ci.yml""#,
        r#""preflightWorkflow":"ci.yml","macosPreflight":"mini""#,
    ));
    let bare = git(&repo.root, &["remote", "get-url", "origin"]);
    git(
        &repo.root,
        &[
            "config",
            &format!("url.{bare}.insteadOf"),
            "https://github.com/o/r",
        ],
    );
    git(
        &repo.root,
        &["remote", "set-url", "origin", "https://github.com/o/r"],
    );
    write_executable(
        &repo.path.join("ssh"),
        "#!/bin/sh\nprintf 'ssh %s\n' \"$*\" >> \"$RELEASE_CHECK_TEST_LOG\"\n/bin/cat >/dev/null\nexit 42\n",
    );
    let output = run_check(&repo, "retry");
    assert!(!output.status.success(), "{}", text(&output.stdout));
    assert!(
        log_lines(&repo)
            .iter()
            .any(|line| line.starts_with("ssh ") && line.contains(&repo.head))
    );
    let result = std::fs::read_to_string(
        repo.root
            .join(".git")
            .join(format!("release-mini-macos/{}/release/1.json", repo.head)),
    )
    .unwrap();
    assert!(result.contains("invalid"), "{result}");
}

#[test]
fn mini_preflight_record_controls_bump_while_hosted_mac_is_queued() {
    mini_preflight_record_controls_bump(false);
}

#[test]
fn mini_preflight_generic_cpu_must_be_confirmed_for_the_fixed_sha() {
    mini_preflight_record_controls_bump(true);
}

fn mini_preflight_record_controls_bump(generic_cpu: bool) {
    let mut manifest = DECLARED.replace(
        r#""preflightWorkflow":"ci.yml""#,
        r#""preflightWorkflow":"ci.yml","macosPreflight":"mini","versionFiles":[{"path":"package.json","kind":"package-json"}]"#,
    );
    if generic_cpu {
        manifest = manifest.replace(
            r#""release":"#,
            r#""platformCheck":{"cpu":"generic"},"release":"#,
        );
    }
    let mut repo = setup(&manifest);
    let bare = git(&repo.root, &["remote", "get-url", "origin"]);
    git(
        &repo.root,
        &[
            "config",
            &format!("url.{bare}.insteadOf"),
            "https://github.com/o/r",
        ],
    );
    git(
        &repo.root,
        &["remote", "set-url", "origin", "https://github.com/o/r"],
    );
    std::fs::write(repo.root.join("package.json"), "{\"version\":\"1.2.3\"}\n").unwrap();
    git(&repo.root, &["add", "package.json"]);
    git(&repo.root, &["commit", "-qm", "declare version"]);
    git(&repo.root, &["branch", "-f", "main"]);
    git(&repo.root, &["push", "-q", "origin", "main", "develop"]);
    repo.head = git(&repo.root, &["rev-parse", "HEAD"]);
    write_executable(
        &repo.path.join("ssh"),
        r#"#!/bin/sh
for last do :; done
/bin/cat >/dev/null
sha=${last##* }
printf '{"repo":"o/r","sha":"%s","os":"macos","arch":"arm64","target":"aarch64-apple-darwin","cargo_flags":{"CARGO_ENCODED_RUSTFLAGS":"","RUSTFLAGS":"","CARGO_ENCODED_RUSTDOCFLAGS":"","RUSTDOCFLAGS":""},"stages":[
{"workspace":".","name":"clippy","exit":0,"count":1,"seconds":5},
{"workspace":".","name":"build","exit":0,"count":1,"seconds":6},
{"workspace":".","name":"nextest","exit":0,"count":10,"seconds":1},
{"workspace":".","name":"doc","exit":0,"count":2,"seconds":1}]}' "$sha"
"#,
    );
    if generic_cpu {
        let rejected = run_check(&repo, "mini");
        assert!(
            !rejected.status.success(),
            "generic CPU requires an explicit mini record"
        );
        let ssh = repo.path.join("ssh");
        let script = std::fs::read_to_string(&ssh).unwrap();
        write_executable(
            &ssh,
            &script.replace(r#""os":"macos""#, r#""os":"macos","cpu":"generic""#),
        );
        std::fs::write(&repo.log, "").unwrap();
    }
    let checked = run_check(&repo, "mini");
    assert!(checked.status.success(), "{}", text(&checked.stderr));
    let attempt_id = if generic_cpu { 2 } else { 1 };
    let record = repo.root.join(".git").join(format!(
        "release-mini-macos/{}/release/{attempt_id}.json",
        repo.head
    ));
    let success = std::fs::read_to_string(&record).unwrap();
    let original: serde_json::Value = serde_json::from_str(&success).unwrap();
    let mut wrong_cpu = original.clone();
    if generic_cpu {
        wrong_cpu["result"]["cpu"] = serde_json::Value::Null;
    } else {
        wrong_cpu["result"]["cpu"] = "generic".into();
    }
    let mut host_flags = original.clone();
    host_flags["result"]["cargo_flags"]["RUSTFLAGS"] = "-C target-cpu=native".into();
    let mut missing_runner = original.clone();
    missing_runner["runner"] = "".into();
    let mut missing_flags = original;
    missing_flags["result"]
        .as_object_mut()
        .unwrap()
        .remove("cargo_flags");
    for invalid in [
        missing_runner.to_string(),
        success.replace("aarch64-apple-darwin", "x86_64-apple-darwin"),
        host_flags.to_string(),
        missing_flags.to_string(),
        wrong_cpu.to_string(),
    ] {
        std::fs::write(&record, invalid).unwrap();
        let rejected = run_cli(&repo, "mini", "patch");
        assert!(!rejected.status.success());
        assert!(
            text(&rejected.stderr).contains("mini macOS 成功記録"),
            "{}",
            text(&rejected.stderr)
        );
        assert_eq!(git(&repo.root, &["rev-parse", "HEAD"]), repo.head);
        assert!(git(&repo.root, &["tag", "--list"]).is_empty());
        assert!(
            std::fs::read_to_string(repo.root.join("package.json"))
                .unwrap()
                .contains("1.2.3")
        );
    }
    // A pre-existing record keeps working after the public plan keys change to camelCase.
    let legacy_plan = success
        .replace(r#""genericCpu""#, r#""generic_cpu""#)
        .replace(r#""cargoWorkspaces""#, r#""cargo_workspaces""#)
        .replace(r#""runIgnored""#, r#""run_ignored""#);
    // A record from a mac chosen with `platform-check --host` names that host.
    assert!(legacy_plan.contains(r#""runner": "mini""#), "{legacy_plan}");
    let legacy_plan = legacy_plan.replace(r#""runner": "mini""#, r#""runner": "other-mac""#);
    std::fs::write(&record, legacy_plan).unwrap();
    let output = run_cli(&repo, "mini", "patch");
    assert!(output.status.success(), "{}", text(&output.stderr));
    assert_eq!(git(&repo.root, &["tag", "--points-at", "HEAD"]), "v1.2.4");
}

#[test]
fn platform_check_validates_and_transfers_the_unpushed_candidate() {
    let repo = mini_versioned_repo(MINI_ONLY);
    let base = repo.head.clone();
    git(
        &repo.root,
        &["commit", "--allow-empty", "-qm", "unpushed candidate"],
    );
    let candidate = git(&repo.root, &["rev-parse", "HEAD"]);
    let bundle = repo.path.join("candidate.bundle");
    write_mini_result(&repo, 0);
    let ssh = repo.path.join("ssh");
    let script = std::fs::read_to_string(&ssh).unwrap();
    write_executable(
        &ssh,
        &script.replace("/bin/cat >/dev/null", "/bin/cat > \"$CAPTURE_BUNDLE\""),
    );
    let repo_config = repo.root.join("candidate-config/develop-tools");
    std::fs::create_dir_all(&repo_config).unwrap();
    std::fs::write(
        repo_config.join("mini-platform-check.json"),
        r#"{"sshAlias":"-invalid"}"#,
    )
    .unwrap();
    let mut command = release_command(&repo, "noauth", "platform-check");
    let output = command
        .args(["--target", "macos", "--sha", &candidate, "--json"])
        .env("XDG_CONFIG_HOME", "candidate-config")
        .env("CAPTURE_BUNDLE", &bundle)
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", text(&output.stderr));
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["repo"], "o/r");
    assert_eq!(result["sha"], candidate);
    assert_eq!(result["target"], "macos");
    assert_eq!(result["status"], "passed");
    assert_eq!(result["native"]["target"], "aarch64-apple-darwin");
    assert_eq!(result["stages"].as_array().unwrap().len(), 4);
    assert_eq!(result["plan"]["cargoWorkspaces"], serde_json::json!(["."]));
    let bundle_path = bundle.to_str().unwrap();
    let heads = git(&repo.root, &["bundle", "list-heads", bundle_path]);
    assert_eq!(heads, format!("{candidate} refs/heads/platform-check"));
    let bytes = std::fs::read(&bundle).unwrap();
    assert!(bytes.starts_with(format!("# v2 git bundle\n-{base} ").as_bytes()));
    assert!(
        !repo
            .root
            .join(".git/release-mini-macos")
            .join(&candidate)
            .join("release")
            .exists()
    );
    assert!(!log_lines(&repo).iter().any(|line| line.starts_with("gh ")));
}

#[test]
fn platform_check_runs_on_the_host_given_by_host_and_records_it() {
    let repo = mini_versioned_repo(MINI_ONLY);
    write_mini_result(&repo, 0);
    let direct = repo
        .root
        .join(".git/release-mini-macos")
        .join(&repo.head)
        .join("direct");
    for (host, attempt) in [(None, 1), (Some("other-mac"), 2)] {
        std::fs::write(&repo.log, "").unwrap();
        let mut command = release_command(&repo, "noauth", "platform-check");
        command.args(["--target", "macos", "--sha", &repo.head, "--json"]);
        if let Some(host) = host {
            command.args(["--host", host]);
        }
        let output = command.output().unwrap();
        assert!(output.status.success(), "{}", text(&output.stderr));
        let expected = host.unwrap_or("mini");
        let calls = log_lines(&repo);
        assert_eq!(calls.len(), 1, "{calls:?}");
        assert!(
            calls[0].contains(&format!(" {expected} ")),
            "{expected}: {calls:?}"
        );
        let record: serde_json::Value =
            serde_json::from_slice(&std::fs::read(direct.join(format!("{attempt}.json"))).unwrap())
                .unwrap();
        assert_eq!(record["runner"], expected);
    }
}

#[test]
fn platform_check_rejects_a_host_that_is_not_an_ssh_destination() {
    let repo = mini_versioned_repo(MINI_ONLY);
    write_mini_result(&repo, 0);
    for host in ["", " ", "a b", "-oProxyCommand=x", "a/b", "a\tb"] {
        let output = release_command(&repo, "noauth", "platform-check")
            .args(["--target", "macos", "--sha", &repo.head, "--json"])
            .args(["--host", host])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2), "{host:?}");
        let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(result["status"], "invalid", "{host:?}");
    }
    let output = release_command(&repo, "noauth", "platform-check")
        .args(["--target", "macos", "--sha", &repo.head, "--host"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(log_lines(&repo).is_empty(), "{:?}", log_lines(&repo));
}

#[test]
fn platform_check_returns_json_when_unselected_or_the_sha_is_invalid() {
    let repo = setup(r#"{"integrationBranch":"develop"}"#);
    use_github_origin(&repo);
    for (sha, code, status) in [
        (repo.head.as_str(), 3, "not_selected"),
        ("HEAD", 2, "invalid"),
    ] {
        let output = release_command(&repo, "noauth", "platform-check")
            .args(["--target", "macos", "--sha", sha, "--json"])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(code), "{}", text(&output.stderr));
        let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(result["status"], status);
        assert_eq!(result["target"], "macos");
    }
    assert!(log_lines(&repo).is_empty());
}

#[test]
fn platform_check_json_separates_transport_failure_and_unverified_native_results() {
    let repo = mini_versioned_repo(MINI_ONLY);
    for (remote_exit, code, state) in [
        (1, 1, "check_failed"),
        (74, 75, "infra_unavailable"),
        (255, 75, "infra_unavailable"),
    ] {
        write_mini_result(&repo, remote_exit);
        let output = release_command(&repo, "noauth", "platform-check")
            .args(["--target", "macos", "--sha", &repo.head, "--json"])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(code), "{}", text(&output.stderr));
        let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(result["status"], state);
        assert_eq!(result["sha"], repo.head);
    }

    write_mini_result(&repo, 0);
    let ssh = repo.path.join("ssh");
    let script = std::fs::read_to_string(&ssh).unwrap();
    write_executable(
        &ssh,
        &script.replace(r#""arch":"arm64""#, r#""arch":"x86_64""#),
    );
    let output = release_command(&repo, "noauth", "platform-check")
        .args(["--target", "macos", "--sha", &repo.head, "--json"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2), "{}", text(&output.stderr));
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["status"], "invalid");
    assert!(result["native"].is_null());
}

fn mini_remote_fixture(manifest: &str) -> (Repo, PathBuf) {
    mini_remote_fixture_with_threads(manifest, Some("3"))
}

fn mini_remote_fixture_with_threads(manifest: &str, threads: Option<&str>) -> (Repo, PathBuf) {
    let repo = mini_versioned_repo(manifest);
    let bare = repo.root.parent().unwrap().join("bare.git");
    let canonical = home(&repo).join("Develop/r");
    std::fs::create_dir_all(canonical.parent().unwrap()).unwrap();
    git(
        repo.root.parent().unwrap(),
        &[
            "clone",
            "-q",
            bare.to_str().unwrap(),
            canonical.to_str().unwrap(),
        ],
    );
    git(
        &canonical,
        &["remote", "set-url", "origin", "https://github.com/o/r"],
    );
    git(
        &canonical,
        &[
            "config",
            &format!("url.{}.insteadOf", bare.display()),
            "https://github.com/o/r",
        ],
    );
    std::fs::create_dir_all(canonical.join(".claude/worktrees")).unwrap();
    write_executable(
        &repo.path.join("run-heavy-check"),
        r#"#!/bin/sh
if [ "$#" -gt 6 ]; then
  exec 7<"$0"
  export DEVELOP_HEAVY_CHECK_SLOT_FD=7 DEVELOP_TEST_WORKERS=5
  FIXTURE_THREADS_SETUP
  export DEVELOP_HEAVY_CHECK_CONTROL_FD=8
else
  [ "${DEVELOP_HEAVY_CHECK_SLOT_FD-}" = 7 ] || { echo 'nested slot marker missing' >&2; exit 42; }
  [ "${NEXTEST_TEST_THREADS-}" = "FIXTURE_THREADS_VALUE" ] || exit 43
  [ "${DEVELOP_TEST_WORKERS-}" = 5 ] || { echo 'test worker limit missing' >&2; exit 46; }
  [ -z "${DEVELOP_HEAVY_CHECK_CONTROL_FD+x}" ] || exit 44
  : <&7 || exit 45
  echo 'reused inherited slot' >&2
fi
shift
exec "$@"
"#
        .replace(
            "FIXTURE_THREADS_SETUP",
            &threads.map_or_else(
                || "unset NEXTEST_TEST_THREADS".into(),
                |threads| format!("export NEXTEST_TEST_THREADS={threads}"),
            ),
        )
        .replace("FIXTURE_THREADS_VALUE", threads.unwrap_or_default())
        .as_str(),
    );
    write_executable(
        &repo.path.join("uname"),
        "#!/bin/sh\ncase $1 in -s) echo Darwin;; -m) echo arm64;; *) exit 2;; esac\n",
    );
    write_executable(
        &repo.path.join("rustc"),
        "#!/bin/sh\nprintf 'host: aarch64-apple-darwin\\n'\n",
    );
    let jq = Command::new("/bin/sh")
        .args(["-c", "command -v jq"])
        .output()
        .unwrap();
    assert!(jq.status.success(), "fixture requires jq");
    write_executable(
        &repo.path.join("jq"),
        &format!("#!/bin/sh\nexec '{}' \"$@\"\n", text(&jq.stdout).trim()),
    );
    write_executable(
        &repo.path.join("ssh"),
        "#!/bin/sh\nunset GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE\nexport PATH=\"$PATH:/usr/bin:/bin\"\nfor last do :; done\nexec /bin/bash -c \"$last\"\n",
    );

    (repo, canonical)
}

#[test]
fn platform_check_executes_the_unpushed_commit_in_the_remote_fixture() {
    let manifest = MINI_ONLY.replace(
        r#""release":"#,
        r#""platformCheck":{"command":["/bin/bash","-c","test \"$(git log -1 --format=%s)\" = unpushed-platform-check && test -z \"${FIXTURE_SECRET+x}\" && test -z \"$(git status --porcelain)\" && run-heavy-check -- /usr/bin/true"]},"release":"#,
    );
    let (repo, canonical) = mini_remote_fixture(&manifest);
    let canonical_head = git(&canonical, &["rev-parse", "HEAD"]);

    git(
        &repo.root,
        &["commit", "--allow-empty", "-qm", "unpushed-platform-check"],
    );
    let candidate = git(&repo.root, &["rev-parse", "HEAD"]);
    let output = release_command(&repo, "noauth", "platform-check")
        .args(["--target", "macos", "--sha", &candidate, "--json"])
        .env("FIXTURE_SECRET", "non-secret sentinel")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stdout={} stderr={}",
        text(&output.stdout),
        text(&output.stderr)
    );
    assert!(text(&output.stderr).contains("reused inherited slot"));
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["sha"], candidate);
    assert_eq!(result["native"]["arch"], "arm64");
    let stages = result["stages"].as_array().unwrap();
    assert_eq!(stages.len(), 1);
    assert_eq!(stages[0]["name"], "command");
    assert_eq!(stages[0]["exit"], 0);
    assert_eq!(git(&canonical, &["rev-parse", "HEAD"]), canonical_head);
    assert!(!git(&canonical, &["for-each-ref", "--format=%(objectname)"]).contains(&candidate));
    assert_eq!(
        std::fs::read_dir(canonical.join(".claude/worktrees"))
            .unwrap()
            .count(),
        0
    );
}

#[test]
fn platform_check_keeps_candidate_failure_when_the_candidate_prints_an_infra_diagnostic() {
    let (repo, _) = mini_remote_fixture(MINI_ONLY);
    write_executable(
        &repo.path.join("cargo"),
        "#!/bin/sh\nif [ \"$1\" = --version ]; then echo 'cargo fixture'; exit 0; fi\necho 'error: No space left on device (os error 28)' >&2\nexit 101\n",
    );
    let output = release_command(&repo, "noauth", "platform-check")
        .args(["--target", "macos", "--sha", &repo.head, "--json"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1), "{}", text(&output.stderr));
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["status"], "check_failed");
    assert_eq!(result["stages"][0]["exit"], 101);
}

#[test]
fn platform_check_reports_failed_host_toolchain_probe_as_infrastructure() {
    let (repo, _) = mini_remote_fixture(MINI_ONLY);
    write_executable(
        &repo.path.join("cargo"),
        "#!/bin/sh\nif [ \"$1\" = --version ]; then echo 'error: no default toolchain configured' >&2; exit 1; fi\necho 'unexpected candidate execution' >&2\nexit 101\n",
    );
    let output = release_command(&repo, "noauth", "platform-check")
        .args(["--target", "macos", "--sha", &repo.head, "--json"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(75), "{}", text(&output.stderr));
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["status"], "infra_unavailable");
    assert_eq!(result["sha"], repo.head);
    assert!(result["reason"].as_str().unwrap().contains("toolchain"));
    assert!(!text(&output.stderr).contains("unexpected candidate execution"));
}

#[test]
fn platform_check_runs_all_root_workspace_stages_with_a_working_repo_toolchain() {
    let manifest = MINI_ONLY.replace(
        r#""release":"#,
        r#""platformCheck":{"cargoWorkspace":".","runIgnored":"kind(lib)"},"release":"#,
    );
    let mut observed = Vec::new();
    for threads in [Some("4"), Some("12"), None] {
        let (repo, _) = mini_remote_fixture_with_threads(&manifest, threads);
        write_executable(
            &repo.path.join("cargo"),
            r#"#!/bin/sh
case "$*" in
    --version) if [ "$PWD" = / ]; then exit 1; else exit 0; fi ;;
    'clippy --workspace --all-targets --locked -- -D warnings'|\
    'build --release --workspace --bins --locked')
        test -f .config/develop-tools.json ;;
    'nextest run --workspace --locked --no-fail-fast --test-threads '*|\
    'test --doc --workspace --locked -- --test-threads '*)
        printf 'fixture cargo: %s\n' "$*"
        test -f .config/develop-tools.json ;;
    *) exit 101 ;;
esac
"#,
        );
        let output = release_command(&repo, "noauth", "platform-check")
            .args(["--target", "macos", "--sha", &repo.head, "--json"])
            .output()
            .unwrap();
        assert!(output.status.success(), "{}", text(&output.stderr));
        let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(result["native"]["target"], "aarch64-apple-darwin");
        let stages = result["stages"].as_array().unwrap();
        assert_eq!(stages.len(), 5);
        for (stage, name) in stages
            .iter()
            .zip(["clippy", "build", "nextest", "ignored", "doc"])
        {
            assert_eq!(stage["workspace"], ".");
            assert_eq!(stage["name"], name);
            assert_eq!(stage["exit"], 0);
        }
        observed.push(
            text(&output.stderr)
                .lines()
                .filter_map(|line| line.strip_prefix("fixture cargo: "))
                .map(str::to_owned)
                .collect::<Vec<_>>(),
        );
    }
    let expected = ["4", "12", "8"].map(|threads| {
        vec![
            format!("nextest run --workspace --locked --no-fail-fast --test-threads {threads}"),
            format!("nextest run --workspace --locked --no-fail-fast --test-threads {threads} --run-ignored only --no-tests=pass -E kind(lib)"),
            format!("test --doc --workspace --locked -- --test-threads {threads}"),
        ]
    });
    assert_eq!(observed, expected);
}

#[test]
fn platform_check_separates_capture_failure_from_candidate_failure() {
    for (cargo_exit, wanted_exit, status) in
        [(0, 75, "infra_unavailable"), (101, 1, "check_failed")]
    {
        let (repo, _) = mini_remote_fixture(MINI_ONLY);
        write_executable(
            &repo.path.join("cargo"),
            &format!("#!/bin/sh\n[ \"$1\" = --version ] && exit 0\nexit {cargo_exit}\n"),
        );
        write_executable(
            &repo.path.join("tee"),
            "#!/bin/sh\n/bin/cat >/dev/null\necho 'tee: Input/output error' >&2\nexit 1\n",
        );
        let output = release_command(&repo, "noauth", "platform-check")
            .args(["--target", "macos", "--sha", &repo.head, "--json"])
            .output()
            .unwrap();
        assert_eq!(
            output.status.code(),
            Some(wanted_exit),
            "{}",
            text(&output.stderr)
        );
        let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(result["status"], status);
        assert_eq!(result["sha"], repo.head);
    }
}

#[test]
fn platform_check_expires_old_direct_records_without_reusing_ids_or_touching_release() {
    let repo = mini_versioned_repo(MINI_ONLY);
    write_mini_result(&repo, 0);
    let invoke = |sha: &str| {
        let output = release_command(&repo, "noauth", "platform-check")
            .args(["--target", "macos", "--sha", sha, "--json"])
            .output()
            .unwrap();
        assert!(output.status.success(), "{}", text(&output.stderr));
        serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap()
    };
    let first = invoke(&repo.head)["attemptId"].as_u64().unwrap();
    let archive = repo.root.join(".git/release-mini-macos");
    let current = archive.join(&repo.head);
    let source = current.join(format!("direct/{first}.json"));
    let old_sha = "f".repeat(40);
    let old = archive.join(&old_sha);
    let old_direct = old.join("direct/1.json");
    let old_release = old.join("release/1.json");
    let recent = old.join("direct/2.json");
    let pending = old.join("direct/3.json");
    let corrupt = old.join("direct/4.json");
    for path in [&old_direct, &old_release] {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    }
    let mut previous: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&source).unwrap()).unwrap();
    previous["sha"] = serde_json::json!(&old_sha);
    previous["attempt_id"] = serde_json::json!(1);
    previous["runner"] = serde_json::json!("other-mac");
    let valid = serde_json::to_vec(&previous).unwrap();
    std::fs::write(&old_direct, &valid).unwrap();
    std::fs::write(&old_release, &valid).unwrap();
    previous["attempt_id"] = serde_json::json!(2);
    std::fs::write(&recent, serde_json::to_vec(&previous).unwrap()).unwrap();
    previous["attempt_id"] = serde_json::json!(3);
    previous["state"] = serde_json::json!("pending");
    std::fs::write(&pending, serde_json::to_vec(&previous).unwrap()).unwrap();
    std::fs::write(&corrupt, b"not a record").unwrap();
    let sweep_stamp = archive.join("direct-sweep.lock");
    let stamp = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&sweep_stamp)
        .unwrap();
    let aged = std::time::SystemTime::now() - std::time::Duration::from_secs(31 * 24 * 3600);
    stamp.set_modified(aged).unwrap();
    for path in [&source, &old_direct, &old_release, &pending, &corrupt] {
        std::fs::File::open(path)
            .unwrap()
            .set_modified(aged)
            .unwrap();
    }

    git(
        &repo.root,
        &["commit", "--allow-empty", "-qm", "new candidate"],
    );
    let next = git(&repo.root, &["rev-parse", "HEAD"]);
    invoke(&next);
    assert!(
        !source.exists(),
        "inspection of the next SHA sweeps past receipts"
    );
    assert!(invoke(&repo.head)["attemptId"].as_u64().unwrap() > first);
    assert!(!old_direct.exists(), "a never-retried SHA must be swept");
    assert_eq!(std::fs::read(old_release).unwrap(), valid);
    assert!(recent.exists());
    assert!(pending.exists());
    assert_eq!(std::fs::read(corrupt).unwrap(), b"not a record");
}

#[test]
fn platform_check_stops_when_candidate_and_default_rustc_fail_for_different_reasons() {
    let (repo, _) = mini_remote_fixture(MINI_ONLY);
    write_executable(
        &repo.path.join("rustc"),
        r#"#!/bin/sh
if [ "$PWD" = / ]; then
    echo 'error: no default toolchain configured' >&2
else
    echo 'error: invalid candidate toolchain manifest' >&2
fi
exit 1
"#,
    );
    let output = release_command(&repo, "noauth", "platform-check")
        .args(["--target", "macos", "--sha", &repo.head, "--json"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2), "{}", text(&output.stderr));
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["status"], "invalid");
}
