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
  mini:0) printf '[]\n' ;;
  mini:1) printf '[%s]\n' "$(run 22 CI in_progress null)" ;;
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
    let mut command = Command::new(env!("CARGO_BIN_EXE_release"));
    develop_tools_core::strip_git_env(&mut command);
    command
        .arg(action)
        .current_dir(&repo.root)
        .env("PATH", &repo.path)
        .env("HOME", home(repo))
        .env("RELEASE_CHECK_TEST_LOG", &repo.log)
        .env("RELEASE_CHECK_TEST_GH_MODE", mode)
        .env("GIT_DIR", "/nowhere/.git")
        .env("GIT_WORK_TREE", "/nowhere")
        .output()
        .unwrap()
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
    let repo = setup(DECLARED);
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
    assert!(
        log_lines(&repo).contains(&"gh workflow run platform-check.yml --ref develop".to_owned()),
        "{:?}",
        log_lines(&repo)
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
            .join(format!("release-mini-macos/{}.json", repo.head)),
    )
    .unwrap();
    assert!(result.contains("failed"), "{result}");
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
printf '{"repo":"o/r","sha":"%s","os":"macos","target":"aarch64-apple-darwin","cargo_flags":{"CARGO_ENCODED_RUSTFLAGS":"","RUSTFLAGS":"","CARGO_ENCODED_RUSTDOCFLAGS":"","RUSTDOCFLAGS":""},"stages":[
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
    let record = repo
        .root
        .join(".git")
        .join(format!("release-mini-macos/{}.json", repo.head));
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
    let mut missing_flags = original;
    missing_flags["result"]
        .as_object_mut()
        .unwrap()
        .remove("cargo_flags");
    for invalid in [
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
    std::fs::write(&record, success).unwrap();
    let output = run_cli(&repo, "mini", "patch");
    assert!(output.status.success(), "{}", text(&output.stderr));
    assert_eq!(git(&repo.root, &["tag", "--points-at", "HEAD"]), "v1.2.4");
}
