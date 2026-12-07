use std::{fs, path::Path, process::Command};

use ci_change_scope::{Scope, changed_paths, classify_paths};

fn git(root: &Path, args: &[&str]) -> String {
    let mut command = develop_tools_core::git(root);
    command.args(args);
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn commit(root: &Path, path: &str, contents: &str) -> String {
    let target = root.join(path);
    fs::create_dir_all(target.parent().unwrap()).unwrap();
    fs::write(target, contents).unwrap();
    git(root, &["add", "--", path]);
    git(root, &["commit", "-q", "-m", path]);
    git(root, &["rev-parse", "HEAD"])
}

#[test]
fn every_commit_is_inspected_even_when_a_disallowed_change_is_reverted() {
    let repo = tempfile::tempdir().unwrap();
    let root = repo.path();
    git(root, &["init", "-q"]);
    git(root, &["config", "user.email", "test@example.invalid"]);
    git(root, &["config", "user.name", "Test"]);
    let before = commit(root, "TODO.md", "before\n");
    commit(root, "config/x.json", "temporary\n");
    git(root, &["rm", "-q", "config/x.json"]);
    git(root, &["commit", "-q", "-m", "remove temporary config"]);
    let head = commit(root, "docs/reviews/a.md", "# Record\n");

    let paths = changed_paths(root, &before, &head).unwrap();
    assert!(paths.contains(&"config/x.json".to_owned()));
    assert_eq!(classify_paths(Some(&paths)), Scope::Heavy);
    assert_cli(root, "push", "false", &before, &head, false);
    assert!(changed_paths(root, &"f".repeat(40), &head).is_none());
}

#[test]
fn all_commits_with_allowed_documents_are_light() {
    let repo = tempfile::tempdir().unwrap();
    let root = repo.path();
    git(root, &["init", "-q"]);
    git(root, &["config", "user.email", "test@example.invalid"]);
    git(root, &["config", "user.name", "Test"]);
    let before = commit(root, "README.md", "base\n");
    commit(root, "TODO.md", "task\n");
    let head = commit(root, "docs/reviews/nested/record.md", "# Record\n");

    let paths = changed_paths(root, &before, &head).unwrap();
    assert_eq!(paths.len(), 2);
    assert_eq!(classify_paths(Some(&paths)), Scope::Light);
}

#[test]
fn cli_prints_only_a_safe_output_when_scope_is_unknown() {
    let output = Command::new(env!("CARGO_BIN_EXE_ci-change-scope"))
        .env("GITHUB_EVENT_NAME", "push")
        .env("FORCED_PUSH", "false")
        .env("BEFORE_SHA", "0".repeat(40))
        .env("HEAD_SHA", "a".repeat(40))
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(output.stdout, b"light=false\n");
}

#[test]
fn cli_selects_light_for_a_document_only_push() {
    let repo = tempfile::tempdir().unwrap();
    let root = repo.path();
    git(root, &["init", "-q"]);
    git(root, &["config", "user.email", "test@example.invalid"]);
    git(root, &["config", "user.name", "Test"]);
    let before = commit(root, "README.md", "base\n");
    let head = commit(root, "docs/reviews/record.md", "# Record\n");

    let output = Command::new(env!("CARGO_BIN_EXE_ci-change-scope"))
        .current_dir(root)
        .env("GITHUB_EVENT_NAME", "push")
        .env("FORCED_PUSH", "false")
        .env("BEFORE_SHA", before)
        .env("HEAD_SHA", head)
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(output.stdout, b"light=true\n");
    assert!(output.stderr.is_empty());
}

#[test]
fn shipper_only_light_scope_admits_the_docs_standard_and_keeps_tool_inputs_heavy() {
    let repo = scope_repo();
    let root = repo.path();
    let before = commit(root, "README.md", "base\n");
    commit(root, "TODO.md", "task\n");
    commit(root, "CHANGELOG.md", "record\n");
    let docs_head = commit(root, "docs/develop-docs.md", "# Documentation standard\n");

    let run = |head: &str, context: &str| {
        let result = Command::new(env!("CARGO_BIN_EXE_ci-change-scope"))
            .current_dir(root)
            .env("GITHUB_EVENT_NAME", "push")
            .env("FORCED_PUSH", "false")
            .env("BEFORE_SHA", &before)
            .env("HEAD_SHA", head)
            .env("CI_CHANGE_SCOPE_CONTEXT", context)
            .output()
            .unwrap();
        assert!(result.status.success());
        result.stdout
    };

    assert_eq!(run(&docs_head, ""), b"light=false\n");
    for protected in [
        "docs/develop-operations.md",
        "docs/claude-commands.md",
        "docs/develop-docs-copy.md",
    ] {
        git(root, &["switch", "--detach", &docs_head]);
        let head = commit(root, protected, "# Tool input or unverified document\n");
        git(root, &["revert", "--no-edit", &head]);
        let protected_head = git(root, &["rev-parse", "HEAD"]);
        assert_eq!(
            run(&protected_head, "develop-meta-shipper"),
            b"light=false\n",
            "{protected}"
        );
    }
    assert_eq!(run(&docs_head, "develop-meta-shipper"), b"light=true\n");
    git(root, &["switch", "--detach", &docs_head]);
    let link_target = git(root, &["rev-parse", "HEAD:README.md"]);
    git(
        root,
        &[
            "update-index",
            "--cacheinfo",
            &format!("120000,{link_target},docs/develop-docs.md"),
        ],
    );
    git(
        root,
        &["commit", "-m", "replace the documentation with a symlink"],
    );
    let non_document_head = git(root, &["rev-parse", "HEAD"]);
    assert_eq!(
        run(&non_document_head, "develop-meta-shipper"),
        b"light=false\n"
    );
}

#[test]
fn cli_selects_light_for_a_scheduled_or_manual_range() {
    let repo = tempfile::tempdir().unwrap();
    let root = repo.path();
    git(root, &["init", "-q"]);
    git(root, &["config", "user.email", "test@example.invalid"]);
    git(root, &["config", "user.name", "Test"]);
    let before = commit(root, "README.md", "base\n");
    let head = commit(root, "docs/reviews/record.md", "# Record\n");

    for event in ["schedule", "workflow_dispatch"] {
        let output = Command::new(env!("CARGO_BIN_EXE_ci-change-scope"))
            .current_dir(root)
            .env("GITHUB_EVENT_NAME", event)
            .env("FORCED_PUSH", "false")
            .env("BEFORE_SHA", &before)
            .env("HEAD_SHA", &head)
            .output()
            .unwrap();
        assert!(output.status.success());
        assert_eq!(output.stdout, b"light=true\n", "event: {event}");
    }
}

// 有効な履歴を使い、入力条件だけが heavy を選ぶことを確かめる。
fn assert_cli(root: &Path, event: &str, forced: &str, before: &str, head: &str, light: bool) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_ci-change-scope"));
    command.current_dir(root);
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("GIT_") {
            command.env_remove(key);
        }
    }
    let output = command
        .env("GITHUB_EVENT_NAME", event)
        .env("FORCED_PUSH", forced)
        .env("BEFORE_SHA", before)
        .env("HEAD_SHA", head)
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(output.stdout, format!("light={light}\n").as_bytes());
}

fn scope_repo() -> tempfile::TempDir {
    let repo = tempfile::tempdir().unwrap();
    git(repo.path(), &["init", "-q"]);
    git(
        repo.path(),
        &["config", "user.email", "test@example.invalid"],
    );
    git(repo.path(), &["config", "user.name", "Test"]);
    git(repo.path(), &["config", "commit.gpgsign", "false"]);
    repo
}

#[test]
fn cli_fails_closed_for_event_force_and_range_boundaries() {
    let repo = scope_repo();
    let root = repo.path();
    let before = commit(root, "README.md", "base\n");
    let head = commit(root, "TODO.md", "task\n");
    assert_cli(root, "push", "false", &before, &head, true);
    for (event, forced) in [
        ("pull_request", "false"),
        ("push", "true"),
        ("push", "null"),
    ] {
        assert_cli(root, event, forced, &before, &head, false);
    }
    for invalid in [
        "0".repeat(40),
        "invalid".into(),
        "g".repeat(40),
        "f".repeat(40),
    ] {
        assert!(changed_paths(root, &invalid, &head).is_none());
        assert_cli(root, "push", "false", &invalid, &head, false);
    }
    assert_eq!(changed_paths(root, &head, &head), Some(vec![]));
    assert_cli(root, "push", "false", &head, &head, false);
    // 両方の commit は存在するが、before は head の祖先ではない。
    assert!(changed_paths(root, &head, &before).is_none());
    assert_cli(root, "push", "false", &head, &before, false);
}

#[test]
fn cli_counts_both_sides_of_a_rename_from_outside_the_allowed_set() {
    let repo = scope_repo();
    let root = repo.path();
    let before = commit(root, "docs/reference/a.md", "record\n");
    fs::create_dir_all(root.join("docs/reviews")).unwrap();
    git(root, &["mv", "docs/reference/a.md", "docs/reviews/a.md"]);
    git(root, &["commit", "-q", "-m", "move record"]);
    let head = git(root, &["rev-parse", "HEAD"]);
    let paths = changed_paths(root, &before, &head).unwrap();
    assert!(paths.contains(&"docs/reference/a.md".to_owned()));
    assert!(paths.contains(&"docs/reviews/a.md".to_owned()));
    assert_cli(root, "push", "false", &before, &head, false);
}

#[cfg(target_os = "linux")]
#[test]
fn cli_fails_closed_for_a_non_utf8_path() {
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt};
    let repo = scope_repo();
    let root = repo.path();
    let before = commit(root, "TODO.md", "base\n");
    fs::create_dir_all(root.join("docs/reviews")).unwrap();
    fs::write(
        root.join(OsStr::from_bytes(b"docs/reviews/invalid-\xff.md")),
        "record\n",
    )
    .unwrap();
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "invalid path"]);
    let head = git(root, &["rev-parse", "HEAD"]);
    assert!(changed_paths(root, &before, &head).is_none());
    assert_cli(root, "push", "false", &before, &head, false);
}

#[test]
fn pre_push_only_skips_a_single_existing_integration_branch_with_record_changes() {
    use std::{io::Write, process::Stdio};

    let repo = scope_repo();
    let root = repo.path();
    let before = commit(root, develop_tools_core::develop_tools_manifest::PATH, "{}");
    let record = commit(root, "docs/reviews/record.md", "# Record\n");
    let code = commit(root, "src/lib.rs", "// code\n");
    let after_revert = {
        git(root, &["revert", "--no-edit", &code]);
        git(root, &["rev-parse", "HEAD"])
    };
    git(
        root,
        &["update-index", "--chmod=+x", "docs/reviews/record.md"],
    );
    git(root, &["commit", "-qm", "make the record executable"]);
    let executable = git(root, &["rev-parse", "HEAD"]);
    let check = |input: &str, expected| {
        let mut child = Command::new(env!("CARGO_BIN_EXE_ci-change-scope"))
            .current_dir(root)
            .arg("--pre-push")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        assert_eq!(output.status.code(), Some(expected), "{input:?}");
        assert!(output.stdout.is_empty());
    };

    let main = |tip: &str, old: &str| format!("refs/heads/main {tip} refs/heads/main {old}\n");
    let record_push = main(&record, &before);
    let tag_push = format!("refs/tags/v1 {record} refs/tags/v1 {}\n", "0".repeat(40));
    check(&record_push, 0);
    for heavy in [
        main(&record, &"0".repeat(40)),
        main(&"0".repeat(40), &before),
        main(&record, &"f".repeat(40)),
        main(&before, &record),
        main(&after_revert, &before),
        main(&executable, &after_revert),
        record_push.replace("refs/heads/main", "refs/heads/other"),
        tag_push.clone(),
        format!("{record_push}{tag_push}"),
        format!("{record_push}\n"),
        format!("(delete) {record} refs/heads/main {before}\n"),
        format!("refs/heads/main {record} refs/heads/main {before} extra\n"),
        String::new(),
    ] {
        check(&heavy, 1);
    }
}

#[test]
fn pre_push_skips_markdown_outside_test_and_fixture_directories() {
    use std::{io::Write, process::Stdio};

    let repo = scope_repo();
    let root = repo.path();
    let before = commit(root, develop_tools_core::develop_tools_manifest::PATH, "{}");
    for path in [
        "README.md",
        "AGENTS.md",
        "docs/reference/a.md",
        "openspec/x.md",
        "skills/x/SKILL.md",
    ] {
        commit(root, path, "# Documentation\n");
    }
    let docs_head = git(root, &["rev-parse", "HEAD"]);
    let pre_push = |head: &str| {
        let mut child = Command::new(env!("CARGO_BIN_EXE_ci-change-scope"))
            .current_dir(root)
            .arg("--pre-push")
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        writeln!(
            child.stdin.take().unwrap(),
            "refs/heads/topic {head} refs/heads/main {before}",
        )
        .unwrap();
        child.wait().unwrap().code()
    };

    for path in [
        "tests/x.md",
        "fixtures/x.md",
        "crates/tool/tests/nested/x.md",
        "examples/fixtures/x.md",
        "docs/reference/a.json",
    ] {
        git(root, &["switch", "--detach", &docs_head]);
        let head = commit(root, path, "changes\n");
        assert_eq!(pre_push(&head), Some(1), "{path}");
    }

    assert_eq!(pre_push(&docs_head), Some(0));
    assert_cli(root, "push", "false", &before, &docs_head, false);
}

#[test]
fn pre_push_reads_the_integration_branch_from_the_pushed_commit() {
    use std::{io::Write, process::Stdio};

    let repo = scope_repo();
    let root = repo.path();
    let without_pin = commit(root, "README.md", "base\n");
    let no_pin_docs = commit(root, "docs/reviews/record.md", "# Record\n");
    let base = commit(
        root,
        develop_tools_core::develop_tools_manifest::PATH,
        r#"{"integrationBranch":"develop"}"#,
    );
    let head = commit(root, "docs/reviews/record.md", "# New record\n");
    // A caller's working copy can differ from the commit it pushes.
    fs::write(
        root.join(develop_tools_core::develop_tools_manifest::PATH),
        r#"{"integrationBranch":"main"}"#,
    )
    .unwrap();

    for (branch, old, new, expected) in [
        ("develop", &base, &head, 0),
        ("main", &base, &head, 1),
        ("main", &without_pin, &no_pin_docs, 1),
    ] {
        let input = format!("refs/heads/topic {new} refs/heads/{branch} {old}\n");
        let mut child = Command::new(env!("CARGO_BIN_EXE_ci-change-scope"))
            .current_dir(root)
            .arg("--pre-push")
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        assert_eq!(child.wait().unwrap().code(), Some(expected), "{input:?}");
    }
}
