//! `develop-docs-check` の入口を、一時 repo の git index に対して実際に起動して確かめる。

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

const BIN: &str = env!("CARGO_BIN_EXE_develop-docs-check");

const DOCS_FOLDER_SCOPE: &str = "config/island-docs-scopes.json";

fn docs_folder_scope() -> serde_json::Value {
    let mut scopes: serde_json::Value =
        serde_json::from_str(include_str!("../src/scope-fixture.json")).expect("scope fixture");
    scopes["version"] = serde_json::json!(2);
    scopes["docsFolders"] = serde_json::json!({
        "recommended": [
            {"name": "adr", "category": "決定", "description": "判断の記録"},
            {"name": "reviews", "category": "記録", "description": "照合結果"},
            {"name": "operations", "category": "正本", "description": "操作手順",
             "aliases": ["guides", "superpowers/plans"]}
        ],
        "discouraged": [{"name": "archive", "description": "履歴に残す"}],
        "repositories": [{"repo": "example/folders"}]
    });
    scopes
}

#[test]
fn docs_folder_check_rejects_an_old_name_with_its_replacement() {
    let dir = island_repo(Some("https://github.com/example/folders.git"));
    let root = dir.path();
    write(root, DOCS_FOLDER_SCOPE, &docs_folder_scope().to_string());
    write(root, "docs/guides/new.md", "# How to\n");
    write(root, "docs/reviews/briefing.md", "# Briefing\n");
    write(
        root,
        "docs/README.md",
        "# docs\n\n[ADR](adr/README.md) · [How to](guides/new.md) · [Briefing](reviews/briefing.md)\n",
    );
    git(root, &["add", "."]);

    let out = run(root, &["--tracked"]);
    let err = stderr(&out);
    assert_eq!(out.status.code(), Some(1), "{err}");
    let findings: Vec<_> = err
        .lines()
        .filter(|line| line.contains("[docs-layout]"))
        .collect();
    assert_eq!(findings.len(), 1, "{err}");
    assert!(findings[0].contains("docs/guides/new.md"), "{err}");
    assert!(findings[0].contains("docs/operations/"), "{err}");
    assert!(root.join("docs/guides/new.md").is_file());
    assert!(!root.join("docs/operations/new.md").exists());
}

#[test]
fn docs_folder_exceptions_match_only_the_declared_repo_and_paths() {
    let dir = island_repo(Some("https://github.com/example/folders.git"));
    let root = dir.path();
    let mut scope = docs_folder_scope();
    scope["docsFolders"]["repositories"][0] = serde_json::json!({
        "repo": "example/folders",
        "rootFiles": [{"name": "overview.md", "reason": "主要な入口"}],
        "extraDirs": [{"name": "snapshots", "reason": "検証用の資料"}],
        "retainedPaths": [{"path": "docs/guides/signed.md", "reason": "署名済み原本"}]
    });
    write(root, DOCS_FOLDER_SCOPE, &scope.to_string());
    write(root, "docs/overview.md", "# Overview\n");
    write(root, "docs/snapshots/first.md", "# Snapshot\n");
    write(root, "docs/guides/signed.md", "# Signed\n");
    write(root, "docs/guides/new.md", "# New\n");
    write(
        root,
        "docs/README.md",
        "# Docs\n\n[ADR](adr/README.md) · [overview](overview.md) · [snapshot](snapshots/first.md) · [signed](guides/signed.md) · [new](guides/new.md)\n",
    );
    git(root, &["add", "."]);
    let out = run(root, &["--tracked"]);
    let err = stderr(&out);
    assert_eq!(out.status.code(), Some(1), "{err}");
    let findings: Vec<_> = err
        .lines()
        .filter(|line| line.contains("[docs-layout]"))
        .collect();
    assert_eq!(findings.len(), 1, "{err}");
    assert!(findings[0].contains("docs/guides/new.md"), "{err}");

    scope["docsLayouts"] = serde_json::json!([{
        "scope": "example/other", "allowedDirs": ["adr", "guides", "snapshots"]
    }]);
    write(root, DOCS_FOLDER_SCOPE, &scope.to_string());
    git(root, &["add", DOCS_FOLDER_SCOPE]);
    git(
        root,
        &[
            "remote",
            "set-url",
            "origin",
            "https://github.com/example/other.git",
        ],
    );
    let other = run(root, &["--tracked"]);
    let err = stderr(&other);
    assert_eq!(other.status.code(), Some(1), "{err}");
    let findings: Vec<_> = err
        .lines()
        .filter(|line| line.contains("[docs-layout]"))
        .collect();
    assert_eq!(findings.len(), 1, "{err}");
    assert!(findings[0].contains("docs/overview.md"), "{err}");
}

#[test]
fn docs_folder_scope_only_changes_use_the_selected_snapshot() {
    let dir = island_repo(Some("https://github.com/example/folders.git"));
    let root = dir.path();
    let scope_path = ".config/island-docs-scopes.json";
    let allowed = docs_folder_scope();
    write(root, scope_path, &allowed.to_string());
    fs::remove_file(root.join(DOCS_FOLDER_SCOPE)).expect("use the current scope path");
    write(root, "docs/reviews/briefing.md", "# Briefing\n");
    write(
        root,
        "docs/README.md",
        "# Docs\n\n[ADR](adr/README.md) · [briefing](reviews/briefing.md)\n",
    );
    git(root, &["add", "."]);
    let out = run(root, &["--tracked"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    git(root, &["commit", "-qm", "initial docs scope"]);
    let base = head(root);

    let mut rejected = allowed.clone();
    rejected["docsFolders"]["recommended"]
        .as_array_mut()
        .expect("recommended folders")
        .retain(|row| row["name"] != "reviews");
    write(root, scope_path, &rejected.to_string());
    git(root, &["add", scope_path]);
    write(root, scope_path, &allowed.to_string());
    let staged = run(root, &["--staged"]);
    let err = stderr(&staged);
    assert_eq!(staged.status.code(), Some(1), "{err}");
    assert!(
        err.contains("docs/reviews/briefing.md: [docs-layout]"),
        "{err}"
    );
    git(root, &["commit", "-qm", "remove reviews from the scope"]);
    let rejected_head = head(root);

    git(root, &["add", scope_path]);
    let range = run(root, &["--range", &base, &rejected_head]);
    let err = stderr(&range);
    assert_eq!(range.status.code(), Some(1), "{err}");
    assert!(
        err.contains("docs/reviews/briefing.md: [docs-layout]"),
        "{err}"
    );
    let tracked = run(root, &["--tracked"]);
    assert_eq!(tracked.status.code(), Some(0), "{}", stderr(&tracked));
}

#[test]
fn docs_folder_scope_rejects_ambiguous_or_invalid_inputs() {
    let dir = island_repo(Some("https://github.com/example/folders.git"));
    let root = dir.path();
    let valid = docs_folder_scope();
    for (field, value, expected) in [
        (
            "repositories",
            serde_json::json!([{"repo": "all"}]),
            "repositories",
        ),
        (
            "repositories",
            serde_json::json!([{"repo": "example/folders", "retainedPaths": [
                {"path": "docs/guides/signed.md", "reason": " "}
            ]}]),
            "retainedPaths",
        ),
        (
            "repositories",
            serde_json::json!([{"repo": "example/folders", "extraDirs": [
                {"name": "guides", "reason": "旧名の誤った許可"}
            ]}]),
            "extraDirs",
        ),
        (
            "recommended",
            serde_json::json!([{"name": "bad/name", "category": "正本",
            "description": "成分が複数"}]),
            "recommended",
        ),
        ("unknown", serde_json::json!(true), "unknown field"),
    ] {
        let mut scope = valid.clone();
        scope["docsFolders"][field] = value;
        write(root, DOCS_FOLDER_SCOPE, &scope.to_string());
        git(root, &["add", DOCS_FOLDER_SCOPE]);
        let out = run(root, &["--tracked"]);
        let err = stderr(&out);
        assert_eq!(out.status.code(), Some(2), "{err}");
        assert!(err.contains(expected), "{err}");
    }

    let mut overlap = valid.clone();
    overlap["docsLayouts"] = serde_json::json!([{"scope": "all", "allowedDirs": ["adr"]}]);
    write(root, DOCS_FOLDER_SCOPE, &overlap.to_string());
    git(root, &["add", DOCS_FOLDER_SCOPE]);
    let out = run(root, &["--tracked"]);
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
    assert!(stderr(&out).contains("配置行が重複"));

    write(root, DOCS_FOLDER_SCOPE, &valid.to_string());
    git(root, &["add", DOCS_FOLDER_SCOPE]);
    git(root, &["remote", "remove", "origin"]);
    let out = run(root, &["--tracked"]);
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
    assert!(stderr(&out).contains("repo ID"));
}

#[test]
fn resident_annotations_fail_the_staged_check() {
    assert_resident_annotation_failure("--staged");
}

#[test]
fn resident_annotations_fail_the_tracked_check() {
    assert_resident_annotation_failure("--tracked");
}

#[test]
fn resident_annotations_fail_the_range_check() {
    assert_resident_annotation_failure("--range");
}

fn assert_resident_annotation_failure(mode: &str) {
    let mut exit_codes = Vec::new();
    for profile in ["default", "public-independent"] {
        let (dir, base) = resident_annotation_fixture(profile);
        let mut args = vec![mode];
        let range_head;
        if mode == "--range" {
            git(dir.path(), &["commit", "-qm", "resident annotations"]);
            range_head = head(dir.path());
            args.extend([base.as_str(), range_head.as_str()]);
        }
        let out = run(dir.path(), &args);
        let err = stderr(&out);
        let locations: Vec<_> = err
            .lines()
            .filter_map(|line| line.split_once(": [resident-annotation]"))
            .map(|(location, _)| {
                location
                    .strip_prefix("develop-docs-check: ")
                    .expect("診断のCLI名")
                    .trim_start_matches("warning: ")
            })
            .collect();
        let mut expected = [
            ".claude/lessons/general.md:2",
            ".claude/rules/tests.md:2",
            "AGENTS.md:5",
        ]
        .to_vec();
        if mode == "--tracked" {
            expected.push("GEMINI.md:2");
        }
        assert_eq!(locations, expected, "{mode} {profile}: {err}");
        exit_codes.push(out.status.code());
        if out.status.code() == Some(1) {
            assert_eq!(
                err.lines().count(),
                expected.len() + 1,
                "{mode} {profile}: {err}"
            );
            assert!(
                err.lines().all(|line| !line.contains("warning:")),
                "{mode} {profile}: {err}"
            );
            assert!(
                err.contains(&format!("{} 件の問題があります", expected.len())),
                "{mode} {profile}: {err}"
            );
        }
        eprintln!("{mode} {profile} exit={:?}\n{err}", out.status.code());
    }
    assert_eq!(
        exit_codes,
        [Some(1), Some(1)],
        "{mode} (default, public-independent)"
    );
}

fn resident_annotation_fixture(profile: &str) -> (tempfile::TempDir, String) {
    let dir = island_repo(None);
    if profile == "public-independent" {
        write(
            dir.path(),
            ".config/develop-tools.json",
            r#"{"docsProfile":"public-independent"}"#,
        );
    }
    git(dir.path(), &["add", "."]);
    let clean = run(dir.path(), &["--tracked"]);
    assert_eq!(clean.status.code(), Some(0), "{}", stderr(&clean));
    let invalid = run(dir.path(), &["--range", "HEAD", "missing-head"]);
    assert_eq!(invalid.status.code(), Some(2), "{}", stderr(&invalid));
    write(
        dir.path(),
        "GEMINI.md",
        "# gemini\n既存の注記（2026-11-13）\n",
    );
    git(dir.path(), &["add", "."]);
    git(dir.path(), &["commit", "-qm", "base"]);
    let base = head(dir.path());
    write(
        dir.path(),
        "AGENTS.md",
        "# agents\n対象（HTTP 400/500）\n目安（100-200 行）\n[手順](docs/reviews/2026-11-13-record.md)\n規約（owner 決定 2026-11-13）（owner決定）\n",
    );
    write(
        dir.path(),
        "CLAUDE.md",
        "# claude\n@.claude/lessons/general.md\n@TODO.md\n@docs/reviews/2026-11-13-record.md\n@docs/adr/0001-test.md\n@CHANGELOG.md\n",
    );
    write(
        dir.path(),
        ".claude/lessons/general.md",
        "# lessons\nowner 決定（11-09）\n@../../CLAUDE.md\n",
    );
    write(
        dir.path(),
        ".claude/rules/tests.md",
        "# tests\n規約 (owner 決定 2026-11-13)\n",
    );
    write(
        dir.path(),
        ".claude/lessons/general-reference.md",
        "# reference\n履歴（2026-11-13）\n",
    );
    write(
        dir.path(),
        "TODO.md",
        "# TODO\n\n## 進行中\n\n- [ ] **項目**。owner 決定（11-09）。\n",
    );
    write(
        dir.path(),
        "docs/reviews/2026-11-13-record.md",
        "# Record\n（owner 決定 2026-11-13）\n",
    );
    write(
        dir.path(),
        "docs/adr/README.md",
        "# ADR\n- [test](0001-test.md)\n",
    );
    write(
        dir.path(),
        "docs/adr/0001-test.md",
        "---\nstatus: accepted\ndate: 2026-11-13\n---\n\n# ADR-0001: Test\n\nChosen option: A\n\n- Good: A\n- Bad: B\n- Neutral: C\n\n（owner 決定 2026-11-13）\n",
    );
    git(dir.path(), &["add", "."]);
    write(
        dir.path(),
        "AGENTS.md",
        "# agents\n別の行に入った未 staged 注記（2026-11-13）\n",
    );
    write(
        dir.path(),
        "CHANGELOG.md",
        "# Changelog\n\n> 古い分は git 履歴に任せる。\n\n## 2026-09\n\n- **成果（2026-09-30）**: 要約（owner 決定）。\n",
    );
    git(dir.path(), &["add", "CHANGELOG.md"]);
    (dir, base)
}

fn git(dir: &Path, args: &[&str]) {
    let mut command = Command::new("git");
    develop_core::strip_git_env(&mut command);
    let out = command
        .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
        .args(args)
        .current_dir(dir)
        .output()
        .expect("git");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn repo(origin: Option<&str>) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    git(dir.path(), &["init", "-q", "-b", "main"]);
    if let Some(url) = origin {
        git(dir.path(), &["remote", "add", "origin", url]);
    }
    // crate の中の fixture（example/* の repo だけの表）を写しとして置く。
    let scopes =
        fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/scope-fixture.json"))
            .expect("scope fixture");
    write(dir.path(), "config/island-docs-scopes.json", &scopes);
    dir
}

/// 共通の検査項目をすべて満たす repo（必須 file、索引、TODO / CHANGELOG の形）。
fn island_repo(origin: Option<&str>) -> tempfile::TempDir {
    let dir = repo(origin);
    for (path, text) in [
        ("README.md", "# 入口\n"),
        ("AGENTS.md", "# agents\n"),
        ("CLAUDE.md", "# claude\n"),
        ("CONTEXT.md", "# context\n"),
        ("docs/README.md", "# docs\n\n[ADR](adr/README.md)\n"),
        ("docs/adr/README.md", "# ADR\n"),
        (
            "TODO.md",
            "# TODO\n\n## 進行中\n\n- [ ] **項目**。現在地。\n",
        ),
        (
            "CHANGELOG.md",
            "# Changelog\n\n> 古い分は git 履歴に任せる。\n\n## 2026-09\n\n- **成果（2026-09-30）**: 要約。\n",
        ),
    ] {
        write(dir.path(), path, text);
    }
    dir
}

fn site_adrs(dir: &Path) {
    write(
        dir,
        "docs/adr/README.md",
        "# ADR\n- [0016](0016-site-production-adr-tdd-workflow.md)\n- [0017](0017-animation-stack.md)\n",
    );
    for (path, number) in [
        ("docs/adr/0016-site-production-adr-tdd-workflow.md", "0016"),
        ("docs/adr/0017-animation-stack.md", "0017"),
    ] {
        write(
            dir,
            path,
            &format!(
                "---\nstatus: accepted\ndate: 2026-09-30\n---\n\n# ADR-{number}: Test\n\nChosen option: A\n\n- Good: A\n- Bad: B\n- Neutral: C\n"
            ),
        );
    }
}

fn write(dir: &Path, path: &str, text: &str) {
    let path = dir.join(path);
    fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
    fs::write(path, text).expect("write");
}

fn run(dir: &Path, args: &[&str]) -> Output {
    let mut command = Command::new(BIN);
    develop_core::strip_git_env(&mut command);
    command.args(args).current_dir(dir).output().expect("run")
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn head(dir: &Path) -> String {
    let out = develop_core::git(dir)
        .args(["rev-parse", "HEAD"])
        .output()
        .expect("rev-parse");
    assert!(out.status.success());
    String::from_utf8(out.stdout)
        .expect("utf8")
        .trim()
        .to_owned()
}

#[test]
fn bun_references_follow_tracked_staged_and_range_snapshots() {
    let dir = repo(None);
    write(
        dir.path(),
        "package.json",
        r#"{"scripts":{"valid":"true"}}"#,
    );
    write(dir.path(), "scripts/valid.ts", "// valid\n");
    write(
        dir.path(),
        "README.md",
        "`bun run valid` and `bun scripts/valid.ts`\n",
    );
    git(dir.path(), &["add", "."]);
    git(dir.path(), &["commit", "-qm", "base"]);
    let base = head(dir.path());

    write(
        dir.path(),
        "README.md",
        "`bun run missing` and `sh scripts/gone.sh`\n",
    );
    git(dir.path(), &["add", "README.md"]);
    let staged = run(dir.path(), &["--staged"]);
    assert_eq!(staged.status.code(), Some(1), "{}", stderr(&staged));
    assert!(stderr(&staged).contains("missing"), "{}", stderr(&staged));
    assert!(
        stderr(&staged).contains("scripts/gone.sh"),
        "{}",
        stderr(&staged)
    );
    let tracked = run(dir.path(), &["--tracked"]);
    assert_eq!(tracked.status.code(), Some(1), "{}", stderr(&tracked));

    git(dir.path(), &["commit", "-qm", "broken"]);
    let current = head(dir.path());
    let range = run(dir.path(), &["--range", &base, &current]);
    assert_eq!(range.status.code(), Some(1), "{}", stderr(&range));
    assert!(
        stderr(&range).contains("scripts/gone.sh"),
        "{}",
        stderr(&range)
    );
}

#[test]
fn changed_package_scripts_recheck_unchanged_markdown() {
    let dir = repo(None);
    write(
        dir.path(),
        "package.json",
        r#"{"scripts":{"valid":"true"}}"#,
    );
    write(dir.path(), "README.md", "`bun run valid`\n");
    git(dir.path(), &["add", "."]);
    git(dir.path(), &["commit", "-qm", "base"]);
    let base = head(dir.path());
    write(dir.path(), "package.json", r#"{"scripts":{}}"#);
    git(dir.path(), &["add", "package.json"]);
    let staged = run(dir.path(), &["--staged"]);
    assert_eq!(staged.status.code(), Some(1), "{}", stderr(&staged));
    assert!(stderr(&staged).contains("valid"), "{}", stderr(&staged));
    git(dir.path(), &["commit", "-qm", "remove script"]);
    let range = run(dir.path(), &["--range", &base, &head(dir.path())]);
    assert_eq!(range.status.code(), Some(1), "{}", stderr(&range));
}

#[test]
fn bun_references_use_workspace_and_historical_exceptions() {
    let dir = repo(None);
    write(dir.path(), "package.json", r#"{"scripts":{"root":"true"}}"#);
    write(
        dir.path(),
        "apps/web/package.json",
        r#"{"name":"web","scripts":{"build":"true"}}"#,
    );
    write(dir.path(), "scripts/real.ts", "// valid\n");
    write(
        dir.path(),
        "README.md",
        "`bun run --filter web build`\n`bun run --cwd apps/web build`\n`cd apps/web && bun run build`\n```sh\nbun run absent\n```\n`bun run <name>`\n`bun run scripts/example.ts`\n`bash scripts/missing.sh`\n",
    );
    write(dir.path(), "CHANGELOG.md", "`bun run old`\n");
    git(dir.path(), &["add", "."]);
    let out = run(dir.path(), &["--tracked"]);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    let err = stderr(&out);
    assert!(err.contains("absent"), "{err}");
    assert!(err.contains("scripts/missing.sh"), "{err}");
    assert!(!err.contains("-> old"), "{err}");
    assert!(!err.contains("apps/web:build"), "{err}");
    assert!(!err.contains("<name>"), "{err}");
}

#[test]
fn rust_only_repo_skips_bun_references() {
    let dir = island_repo(None);
    write(
        dir.path(),
        "README.md",
        "`bun run absent` and `sh scripts/missing.sh`\n",
    );
    git(dir.path(), &["add", "."]);
    let out = run(dir.path(), &["--tracked"]);
    assert!(out.status.success(), "{}", stderr(&out));
}

#[test]
fn changed_workspace_package_and_script_path_recheck_referrers() {
    let dir = repo(None);
    write(dir.path(), "package.json", r#"{"scripts":{}}"#);
    write(
        dir.path(),
        "apps/web/package.json",
        r#"{"name":"web","scripts":{"build":"true"}}"#,
    );
    write(dir.path(), "scripts/build.sh", "echo build\n");
    write(
        dir.path(),
        "README.md",
        "`bun run --filter web build`\n`sh scripts/build.sh`\n",
    );
    git(dir.path(), &["add", "."]);
    git(dir.path(), &["commit", "-qm", "base"]);
    let base = head(dir.path());

    write(
        dir.path(),
        "apps/web/package.json",
        r#"{"name":"web","scripts":{}}"#,
    );
    git(dir.path(), &["rm", "scripts/build.sh"]);
    git(dir.path(), &["add", "apps/web/package.json"]);
    let staged = run(dir.path(), &["--staged"]);
    assert_eq!(staged.status.code(), Some(1), "{}", stderr(&staged));
    assert!(
        stderr(&staged).contains("apps/web:build"),
        "{}",
        stderr(&staged)
    );
    assert!(
        stderr(&staged).contains("scripts/build.sh"),
        "{}",
        stderr(&staged)
    );

    git(dir.path(), &["commit", "-qm", "remove targets"]);
    let range = run(dir.path(), &["--range", &base, &head(dir.path())]);
    assert_eq!(range.status.code(), Some(1), "{}", stderr(&range));
    assert!(
        stderr(&range).contains("apps/web:build"),
        "{}",
        stderr(&range)
    );
    assert!(
        stderr(&range).contains("scripts/build.sh"),
        "{}",
        stderr(&range)
    );
}

#[test]
fn workspace_readme_uses_its_own_package_and_scripts_directory() {
    let dir = island_repo(None);
    write(dir.path(), "package.json", r#"{"scripts":{}}"#);
    write(
        dir.path(),
        "apps/web/package.json",
        r#"{"name":"web","scripts":{"build":"true"}}"#,
    );
    write(dir.path(), "apps/web/scripts/local.sh", "echo local\n");
    write(
        dir.path(),
        "apps/web/README.md",
        "`bun run build`\n`sh scripts/local.sh`\n",
    );
    git(dir.path(), &["add", "."]);
    let out = run(dir.path(), &["--tracked"]);
    assert!(out.status.success(), "{}", stderr(&out));
}

#[test]
fn root_script_removed_from_workspace_readme_is_reported_in_diff_modes() {
    let dir = repo(None);
    write(dir.path(), "package.json", r#"{"scripts":{"lint":"true"}}"#);
    write(
        dir.path(),
        "apps/web/package.json",
        r#"{"name":"web","scripts":{}}"#,
    );
    write(dir.path(), "apps/web/README.md", "`bun run lint`\n");
    git(dir.path(), &["add", "."]);
    git(dir.path(), &["commit", "-qm", "base"]);
    let base = head(dir.path());
    write(dir.path(), "package.json", r#"{"scripts":{}}"#);
    git(dir.path(), &["add", "package.json"]);
    let staged = run(dir.path(), &["--staged"]);
    assert_eq!(staged.status.code(), Some(1), "{}", stderr(&staged));
    assert!(
        stderr(&staged).contains("apps/web:lint"),
        "{}",
        stderr(&staged)
    );
    git(dir.path(), &["commit", "-qm", "remove lint"]);
    let range = run(dir.path(), &["--range", &base, &head(dir.path())]);
    assert_eq!(range.status.code(), Some(1), "{}", stderr(&range));
    assert!(
        stderr(&range).contains("apps/web:lint"),
        "{}",
        stderr(&range)
    );
}

#[test]
fn workspace_name_change_rechecks_filter_references() {
    let dir = repo(None);
    write(dir.path(), "package.json", r#"{"scripts":{}}"#);
    write(
        dir.path(),
        "apps/web/package.json",
        r#"{"name":"web","scripts":{"build":"true"}}"#,
    );
    write(dir.path(), "README.md", "`bun run --filter web build`\n");
    git(dir.path(), &["add", "."]);
    git(dir.path(), &["commit", "-qm", "base"]);
    let base = head(dir.path());
    write(
        dir.path(),
        "apps/web/package.json",
        r#"{"name":"site","scripts":{"build":"true"}}"#,
    );
    git(dir.path(), &["add", "apps/web/package.json"]);
    let staged = run(dir.path(), &["--staged"]);
    assert_eq!(staged.status.code(), Some(1), "{}", stderr(&staged));
    assert!(stderr(&staged).contains("web:build"), "{}", stderr(&staged));
    git(dir.path(), &["commit", "-qm", "rename workspace"]);
    let range = run(dir.path(), &["--range", &base, &head(dir.path())]);
    assert_eq!(range.status.code(), Some(1), "{}", stderr(&range));
}

#[test]
fn historical_and_external_examples_do_not_hide_local_missing_scripts() {
    let dir = island_repo(Some("https://github.com/example/current.git"));
    write(dir.path(), "package.json", r#"{"scripts":{}}"#);
    write(dir.path(), "docs/reviews/old.md", "# old\n`bun run old`\n");
    write(
        dir.path(),
        "README.md",
        "他 repo（sample）の `bun run external`\n`bun run device:rtx|swx` は選択肢\n`bun run local_missing`\n",
    );
    git(dir.path(), &["add", "."]);
    let out = run(dir.path(), &["--tracked"]);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    let err = stderr(&out);
    assert!(err.contains("local_missing"), "{err}");
    assert!(!err.contains("external"), "{err}");
    assert!(!err.contains("device:rtx|swx"), "{err}");
    assert!(!err.contains("old"), "{err}");
}

#[test]
fn legacy_superpowers_paths_are_checked() {
    let dir = island_repo(None);
    write(dir.path(), "package.json", r#"{"scripts":{}}"#);
    write(
        dir.path(),
        "docs/agents/retired-identifiers.json",
        r#"[{"identifier":"/old-skill","retiredOn":"2026-08-11","reason":"改名した"}]"#,
    );
    let paths = [
        "docs/superpowers/plans/check.md",
        "docs/superpowers/specs/check.md",
    ];
    for path in paths {
        write(
            dir.path(),
            path,
            "# Check\n/old-skill を呼ぶ。\n`bun run missing_superpowers_script`\n",
        );
    }
    git(dir.path(), &["add", "."]);

    let out = run(dir.path(), &["--tracked"]);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    let err = stderr(&out);
    for path in paths {
        assert!(err.contains(&format!("{path}:2: [retired-term]")), "{err}");
        assert!(
            err.contains(&format!(
                "{path}:3: [script] bun run script がありません -> missing_superpowers_script"
            )),
            "{err}"
        );
    }
}

#[test]
fn ci_and_lefthook_contexts_do_not_hide_missing_bun_scripts() {
    let dir = island_repo(Some("https://github.com/example/current.git"));
    write(dir.path(), "package.json", r#"{"scripts":{}}"#);
    write(
        dir.path(),
        "README.md",
        "CI の `bun run missing1`\nlefthook の `bun run missing2`\n",
    );
    git(dir.path(), &["add", "."]);
    let out = run(dir.path(), &["--tracked"]);
    let err = stderr(&out);
    assert_eq!(out.status.code(), Some(1), "{err}");
    assert!(err.contains("missing1"), "{err}");
    assert!(err.contains("missing2"), "{err}");
}

#[test]
fn repo_scope_copy_controls_limits_and_unknown_external_repo_examples() {
    let dir = island_repo(Some("https://github.com/example/current.git"));
    write(dir.path(), "package.json", r#"{"scripts":{}}"#);
    write(
        dir.path(),
        "config/island-docs-scopes.json",
        r#"{"version":1,"byteLimits":[{"scope":"all","path":"README.md","maxBytes":20}],"linkSourceExclusions":[],"hostPathLinkAllowScopes":[],"indexRecordDirs":[{"scope":"all","dirs":["reviews"]}],"indexRequirements":[],"docsLayouts":[]}"#,
    );
    write(
        dir.path(),
        "README.md",
        "# a deliberately long README\n他 repo（sample）の `bun run external`\n子 repo の `bun run child_example`\n配布する `bun run distributed_example`\n`bun run missing`\n",
    );
    git(dir.path(), &["add", "."]);
    let out = run(dir.path(), &["--tracked"]);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    let err = stderr(&out);
    assert!(err.contains("README.md: 容量上限"), "{err}");
    assert!(err.contains("missing"), "{err}");
    assert!(!err.contains("external"), "{err}");
    assert!(!err.contains("child_example"), "{err}");
    assert!(!err.contains("distributed_example"), "{err}");
}

/// 内蔵の表は無い。写しの無い repo は、どの mode でも検査せずに失敗する。
#[test]
fn missing_repo_scope_copy_fails_without_checking() {
    let dir = island_repo(None);
    fs::remove_file(dir.path().join("config/island-docs-scopes.json")).expect("remove fixture");
    git(dir.path(), &["add", "."]);
    for args in [&["--tracked"][..], &["--staged"][..]] {
        write(dir.path(), "README.md", "# 入口\n[gone](gone.md)\n");
        git(dir.path(), &["add", "README.md"]);
        let out = run(dir.path(), args);
        let err = stderr(&out);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {err}");
        assert!(
            err.contains("config/island-docs-scopes.json がありません"),
            "{args:?}: {err}"
        );
        assert!(!err.contains("gone.md"), "{args:?}: {err}");
        assert!(!err.contains("panicked"), "{args:?}: {err}");
    }
}

#[test]
fn staged_and_range_read_scope_copy_from_their_snapshot() {
    let dir = island_repo(None);
    git(dir.path(), &["add", "."]);
    git(dir.path(), &["commit", "-qm", "base"]);
    let base = head(dir.path());
    let scope = |limit| {
        format!(
            "{{\"version\":1,\"byteLimits\":[{{\"scope\":\"all\",\"path\":\"README.md\",\"maxBytes\":{limit}}}],\"linkSourceExclusions\":[],\"hostPathLinkAllowScopes\":[],\"indexRecordDirs\":[{{\"scope\":\"all\",\"dirs\":[\"reviews\"]}}],\"indexRequirements\":[],\"docsLayouts\":[]}}"
        )
    };
    write(dir.path(), "config/island-docs-scopes.json", &scope(10));
    write(dir.path(), "README.md", "# more than ten bytes\n");
    git(
        dir.path(),
        &["add", "README.md", "config/island-docs-scopes.json"],
    );
    write(dir.path(), "config/island-docs-scopes.json", &scope(1000));
    let staged = run(dir.path(), &["--staged"]);
    assert_eq!(staged.status.code(), Some(1), "{}", stderr(&staged));
    assert!(
        stderr(&staged).contains("README.md: 容量上限"),
        "{}",
        stderr(&staged)
    );

    git(dir.path(), &["commit", "-qm", "limited"]);
    let current = head(dir.path());
    let range = run(dir.path(), &["--range", &base, &current]);
    assert_eq!(range.status.code(), Some(1), "{}", stderr(&range));
    assert!(
        stderr(&range).contains("README.md: 容量上限"),
        "{}",
        stderr(&range)
    );
}

const NEW_SCOPE_COPY: &str = ".config/island-docs-scopes.json";
const OLD_SCOPE_COPY: &str = "config/island-docs-scopes.json";

fn scope_with_limit(limit: usize) -> String {
    format!(
        "{{\"version\":1,\"byteLimits\":[{{\"scope\":\"all\",\"path\":\"README.md\",\"maxBytes\":{limit}}}],\"linkSourceExclusions\":[],\"hostPathLinkAllowScopes\":[],\"indexRecordDirs\":[{{\"scope\":\"all\",\"dirs\":[\"reviews\"]}}],\"indexRequirements\":[],\"docsLayouts\":[]}}"
    )
}

/// 旧配置を外して新配置だけにした repo。
fn repo_with_new_placement_only() -> tempfile::TempDir {
    let dir = island_repo(None);
    let scopes = fs::read_to_string(dir.path().join(OLD_SCOPE_COPY)).expect("fixture");
    fs::remove_file(dir.path().join(OLD_SCOPE_COPY)).expect("remove old");
    write(dir.path(), NEW_SCOPE_COPY, &scopes);
    dir
}

#[test]
fn new_placement_alone_is_read_in_every_mode() {
    let dir = repo_with_new_placement_only();
    write(dir.path(), "README.md", "# 入口\n[gone](gone.md)\n");
    git(dir.path(), &["add", "."]);
    for args in [&["--tracked"][..], &["--staged"][..]] {
        let out = run(dir.path(), args);
        let err = stderr(&out);
        assert_eq!(out.status.code(), Some(1), "{args:?}: {err}");
        assert!(err.contains("gone.md"), "{args:?}: {err}");
    }
    git(dir.path(), &["commit", "-qm", "new placement"]);
    let base = head(dir.path());
    write(dir.path(), "README.md", "# 入口\n[gone2](gone2.md)\n");
    git(dir.path(), &["add", "."]);
    git(dir.path(), &["commit", "-qm", "broken link"]);
    let range = run(dir.path(), &["--range", &base, &head(dir.path())]);
    assert_eq!(range.status.code(), Some(1), "{}", stderr(&range));
    assert!(stderr(&range).contains("gone2.md"), "{}", stderr(&range));
}

#[test]
fn both_placements_stop_even_with_identical_bytes() {
    let dir = island_repo(None);
    let same = fs::read_to_string(dir.path().join(OLD_SCOPE_COPY)).expect("old");
    write(dir.path(), NEW_SCOPE_COPY, &same);
    git(dir.path(), &["add", "."]);
    let out = run(dir.path(), &["--tracked"]);
    let err = stderr(&out);
    assert_eq!(out.status.code(), Some(2), "{err}");
    assert!(err.contains(NEW_SCOPE_COPY), "{err}");
    assert!(err.contains(OLD_SCOPE_COPY), "{err}");
    assert!(!err.contains("panicked"), "{err}");
}

#[test]
fn index_copy_wins_over_a_different_working_tree_copy() {
    let dir = repo_with_new_placement_only();
    write(dir.path(), NEW_SCOPE_COPY, &scope_with_limit(10));
    write(dir.path(), "README.md", "# more than ten bytes\n");
    git(dir.path(), &["add", "."]);
    // 作業木だけ大きな上限に変えても、index の新配置（上限 10）で判定する。
    write(dir.path(), NEW_SCOPE_COPY, &scope_with_limit(100_000));
    for args in [&["--tracked"][..], &["--staged"][..]] {
        let out = run(dir.path(), args);
        assert_eq!(out.status.code(), Some(1), "{args:?}: {}", stderr(&out));
        assert!(
            stderr(&out).contains("README.md: 容量上限"),
            "{}",
            stderr(&out)
        );
    }
}

#[test]
fn working_tree_new_placement_is_not_a_fallback_for_a_legacy_head() {
    let dir = island_repo(None);
    git(dir.path(), &["add", "."]);
    git(dir.path(), &["commit", "-qm", "base"]);
    let base = head(dir.path());
    write(dir.path(), "README.md", "# more than ten bytes\n");
    write(dir.path(), OLD_SCOPE_COPY, &scope_with_limit(10));
    git(dir.path(), &["add", "."]);
    git(dir.path(), &["commit", "-qm", "legacy head"]);
    // 作業木に新配置を足しても、range の head tree は旧配置だけ。
    write(dir.path(), NEW_SCOPE_COPY, &scope_with_limit(100_000));
    let out = run(dir.path(), &["--range", &base, &head(dir.path())]);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert!(
        stderr(&out).contains("README.md: 容量上限"),
        "{}",
        stderr(&out)
    );
}

#[cfg(unix)]
#[test]
fn symlinked_scope_copy_is_rejected_without_falling_through_to_the_other() {
    use std::os::unix::fs::symlink;
    let dir = island_repo(None);
    let scopes = fs::read_to_string(dir.path().join(OLD_SCOPE_COPY)).expect("old");
    write(dir.path(), "real/scopes.json", &scopes);
    // 新配置が symlink、旧配置が通常 file: 旧へ進まず停止する。
    fs::create_dir_all(dir.path().join(".config")).expect("mkdir");
    symlink("../real/scopes.json", dir.path().join(NEW_SCOPE_COPY)).expect("symlink");
    git(dir.path(), &["add", "."]);
    let out = run(dir.path(), &["--tracked"]);
    let err = stderr(&out);
    assert_eq!(out.status.code(), Some(2), "{err}");
    assert!(err.contains(NEW_SCOPE_COPY), "{err}");
    assert!(!err.contains("panicked"), "{err}");

    // 旧配置だけが symlink のときも同様に停止する（欠落扱いで黙らない）。
    fs::remove_file(dir.path().join(NEW_SCOPE_COPY)).expect("rm");
    fs::remove_file(dir.path().join(OLD_SCOPE_COPY)).expect("rm");
    symlink("../real/scopes.json", dir.path().join(OLD_SCOPE_COPY)).expect("symlink");
    git(dir.path(), &["add", "-A"]);
    let out = run(dir.path(), &["--tracked"]);
    let err = stderr(&out);
    assert_eq!(out.status.code(), Some(2), "{err}");
    assert!(
        err.contains("symlink") || err.contains("通常 file"),
        "{err}"
    );
}

#[test]
fn invalid_json_names_the_selected_new_path() {
    let dir = repo_with_new_placement_only();
    write(dir.path(), NEW_SCOPE_COPY, "not json");
    git(dir.path(), &["add", "."]);
    let out = run(dir.path(), &["--tracked"]);
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
    assert!(stderr(&out).contains(NEW_SCOPE_COPY), "{}", stderr(&out));
}

#[test]
fn invalid_scope_copy_reports_an_error_without_panicking() {
    let dir = island_repo(None);
    write(dir.path(), "config/island-docs-scopes.json", "not json");
    git(dir.path(), &["add", "."]);
    let out = run(dir.path(), &["--tracked"]);
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
    assert!(stderr(&out).contains("config/island-docs-scopes.json"));
    assert!(!stderr(&out).contains("panicked"));
}

#[test]
fn repo_name_with_underscore_does_not_hide_its_own_script() {
    let dir = island_repo(Some("https://github.com/example/unknown_project.git"));
    write(dir.path(), "package.json", r#"{"scripts":{}}"#);
    write(
        dir.path(),
        "README.md",
        "unknown_project の `bun run own_missing`\n",
    );
    git(dir.path(), &["add", "."]);
    let out = run(dir.path(), &["--tracked"]);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert!(stderr(&out).contains("own_missing"), "{}", stderr(&out));
}

#[test]
fn named_repo_context_without_explicit_marker_checks_missing_script() {
    let dir = island_repo(Some("https://github.com/example/current.git"));
    write(dir.path(), "package.json", r#"{"scripts":{}}"#);
    write(
        dir.path(),
        "README.md",
        "sample 調査では通常の `bun run ship` を使う\nsample の `bun run named_missing`\n",
    );
    git(dir.path(), &["add", "."]);
    let out = run(dir.path(), &["--tracked"]);
    let err = stderr(&out);
    assert_eq!(out.status.code(), Some(1), "{err}");
    assert!(
        err.contains("README.md:1: [script] bun run script がありません -> ship"),
        "{err}"
    );
    assert!(
        err.contains("README.md:2: [script] bun run script がありません -> named_missing"),
        "{err}"
    );
}

#[test]
fn help_uses_the_shared_sections() {
    let out = Command::new(BIN).arg("--help").output().expect("help");
    assert!(out.status.success());
    let text = String::from_utf8_lossy(&out.stdout);
    for section in [
        "Usage: develop-docs-check",
        "--range <base> <head>",
        "Default:",
        "Writes:",
        "Exit:",
        "0 = エラーなし（--staged の TODO・CHANGELOG の体裁・容量は警告）",
        "1 = エラーあり（常駐文書の決定日・決定者の注記 [resident-annotation] を含む）",
        "Examples:",
    ] {
        assert!(text.contains(section), "{section}\n{text}");
    }
}

#[test]
fn a_mode_is_required_and_modes_are_exclusive() {
    let dir = repo(None);
    for args in [
        &[][..],
        &["--tracked", "--staged"],
        &["--tracked", "--index-file", "x"],
    ] {
        let out = run(dir.path(), args);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {}", stderr(&out));
    }
}

#[test]
fn duplicate_explicit_anchors_fail_with_each_line() {
    let dir = island_repo(None);
    write(
        dir.path(),
        "README.md",
        concat!(
            "# Index\n\n",
            "<a id=\"target\"></a>\n",
            "<div class=\"note\"\n  ID = 'target'></div>\n",
            "<a name=\"target\"></a>\n\n",
            "`<a id=\"target\"></a>`\n",
            "<!-- <a id=\"target\"></a> -->\n",
            "```html\n<a id=\"target\"></a>\n```\n",
        ),
    );
    git(dir.path(), &["add", "."]);
    let out = run(dir.path(), &["--tracked"]);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert_eq!(
        stderr(&out),
        "develop-docs-check: README.md:3: [duplicate-anchor] 明示 anchor \"target\" が重複しています（行: 3, 5, 6）\ndevelop-docs-check: 1 件の問題があります\n",
    );
}

#[test]
fn repeated_headings_keep_numbered_fragments_without_warning() {
    let dir = island_repo(None);
    write(
        dir.path(),
        "README.md",
        "# Index\n\n[項目](#section-1)\n\n## Section\n\n## Section\n",
    );
    git(dir.path(), &["add", "."]);
    let out = run(dir.path(), &["--tracked"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(stderr(&out), "");
}

#[test]
fn tracked_checks_archive_link_depth_and_anchor() {
    let dir = island_repo(None);
    write(
        dir.path(),
        "docs/README.md",
        "# docs\n\n[ADR](adr/README.md)\n\n## Target\n",
    );
    write(
        dir.path(),
        "openspec/changes/archive/change/tasks.md",
        "# Tasks\n\n[target](../../../../../docs/README.md#target)\n",
    );
    git(dir.path(), &["add", "."]);

    let out = run(dir.path(), &["--tracked"]);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert_eq!(
        stderr(&out),
        "develop-docs-check: openspec/changes/archive/change/tasks.md:3: repo の外を指しています -> ../../../../../docs/README.md#target\ndevelop-docs-check: 1 件の問題があります\n",
    );

    write(
        dir.path(),
        "openspec/changes/archive/change/tasks.md",
        "# Tasks\n\n[target](../../../../docs/README.md#target)\n",
    );
    git(dir.path(), &["add", "."]);
    let out = run(dir.path(), &["--tracked"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(stderr(&out).is_empty(), "{}", stderr(&out));

    write(
        dir.path(),
        "openspec/changes/archive/change/tasks.md",
        "# Tasks\n\n[target](../../../../docs/README.md#missing)\n",
    );
    git(dir.path(), &["add", "."]);
    let out = run(dir.path(), &["--tracked"]);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert_eq!(
        stderr(&out),
        "develop-docs-check: openspec/changes/archive/change/tasks.md:3: リンク先に見出しがありません -> ../../../../docs/README.md#missing\ndevelop-docs-check: 1 件の問題があります\n",
    );
}

#[test]
fn tracked_reports_broken_links_and_ignores_untracked_files() {
    let dir = repo(None);
    write(
        dir.path(),
        "README.md",
        "[a](docs/a.md) [u](untracked.md)\n",
    );
    write(
        dir.path(),
        "docs/a.md",
        "# A\n[top](../README.md#nothing)\n",
    );
    git(
        dir.path(),
        &[
            "add",
            "README.md",
            "docs/a.md",
            "config/island-docs-scopes.json",
        ],
    );
    // 手元にはあるが tracked ではない。
    write(dir.path(), "untracked.md", "# u\n");

    let out = run(dir.path(), &["--tracked"]);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    let err = stderr(&out);
    assert!(
        err.contains("README.md:1: リンク先が tracked にありません -> untracked.md"),
        "{err}"
    );
    assert!(
        err.contains("docs/a.md:2: リンク先に見出しがありません -> ../README.md#nothing"),
        "{err}"
    );
}

#[test]
fn tracked_rejects_host_paths_in_markdown_references_and_html() {
    let dir = island_repo(None);
    write(
        dir.path(),
        "README.md",
        "# 入口\n[home](/home/u/out.md)\n[users](/Users/u/out.md)\n[tilde](~/out.md)\n[file][local]\n[local]: file:///home/u/out.md\n<a class=\"nav\" href='/home/u/out.md'>host</a>\n[inside](docs/README.md) [web](https://example.com/)\n`[code](/home/u/out.md)`\n```markdown\n[fence](/home/u/out.md)\n```\n",
    );
    git(dir.path(), &["add", "."]);

    let out = run(dir.path(), &["--tracked"]);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    let err = stderr(&out);
    for (line, target) in [
        (2, "/home/u/out.md"),
        (3, "/Users/u/out.md"),
        (4, "~/out.md"),
        (6, "file:///home/u/out.md"),
        (7, "/home/u/out.md"),
    ] {
        assert!(
            err.contains(&format!(
                "README.md:{line}: 端末の path を指しています -> {target}"
            )),
            "{err}"
        );
    }
    assert!(!err.contains("README.md:8:"), "{err}");
    assert!(!err.contains("README.md:9:"), "{err}");
    assert!(!err.contains("README.md:11:"), "{err}");
}

#[test]
fn tracked_allows_home_path_links_only_for_the_allowed_repo() {
    let content = "# 入口\n[home](/home/u/out.md) [users](/Users/u/out.md) [tilde](~/out.md)\n";
    for (origin, allowed) in [
        (Some("git@github.com:example/home.git"), true),
        (Some("git@github.com:owner/other.git"), false),
        (None, false),
    ] {
        let dir = island_repo(origin);
        write(dir.path(), "README.md", content);
        git(dir.path(), &["add", "."]);
        let out = run(dir.path(), &["--tracked"]);
        let err = stderr(&out);
        if allowed {
            assert!(out.status.success(), "{origin:?}: {err}");
        } else {
            assert_eq!(out.status.code(), Some(1), "{origin:?}: {err}");
            for target in ["/home/u/out.md", "/Users/u/out.md", "~/out.md"] {
                assert!(err.contains(target), "{origin:?}: {err}");
            }
        }
    }

    let home = island_repo(Some("git@github.com:example/home.git"));
    write(
        home.path(),
        "README.md",
        "# 入口\n[file](file:///home/u/out.md)\n",
    );
    git(home.path(), &["add", "."]);
    let out = run(home.path(), &["--tracked"]);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert!(stderr(&out).contains("file:///home/u/out.md"));
}

#[test]
fn tracked_passes_a_clean_repository() {
    let dir = island_repo(None);
    write(
        dir.path(),
        "README.md",
        "# 入口\n[a](docs/a.md#a) [top](#入口)\n",
    );
    write(
        dir.path(),
        "docs/README.md",
        "# docs\n\n[ADR](adr/README.md) [a](a.md)\n",
    );
    write(dir.path(), "docs/a.md", "# A\n");
    git(dir.path(), &["add", "."]);
    let out = run(dir.path(), &["--tracked"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "develop-docs-check: OK (9 文書)\n"
    );
}

#[test]
fn tracked_allows_missing_and_duplicate_adr_index_entries() {
    let dir = island_repo(None);
    let adr = "---\nstatus: superseded by ADR-0002\ndate: 2026-09-30\n---\n\n# ADR-0001: First\n\nChosen option: A\n- Good: A\n- Bad: B\n- Neutral: C\n";
    write(dir.path(), "docs/adr/0001-first.md", adr);
    write(
        dir.path(),
        "docs/adr/README.md",
        "# ADR\n- [First](0001-first.md)\n- [Again](0001-first.md#adr-0001-first)\n",
    );
    git(dir.path(), &["add", "."]);
    let out = run(dir.path(), &["--tracked"]);
    let err = stderr(&out);
    assert_eq!(out.status.code(), Some(1), "{err}");
    assert!(err.contains("後継 ADR-0002 が存在しません"), "{err}");

    write(
        dir.path(),
        "docs/adr/0002-second.md",
        &adr.replace("superseded by ADR-0002", "accepted")
            .replace("ADR-0001", "ADR-0002"),
    );
    git(dir.path(), &["add", "."]);
    let out = run(dir.path(), &["--tracked"]);
    assert!(out.status.success(), "{}", stderr(&out));
}

#[test]
fn staged_and_range_allow_duplicate_adr_index_entries_and_check_successors() {
    let dir = island_repo(None);
    let adr = "---\nstatus: superseded by ADR-0002\ndate: 2026-09-30\n---\n\n# ADR-0001: First\n\nChosen option: A\n- Good: A\n- Bad: B\n- Neutral: C\n";
    write(dir.path(), "docs/adr/0001-first.md", adr);
    write(
        dir.path(),
        "docs/adr/0002-second.md",
        &adr.replace("superseded by ADR-0002", "accepted")
            .replace("ADR-0001", "ADR-0002"),
    );
    write(
        dir.path(),
        "docs/adr/README.md",
        "# ADR\n- [First](0001-first.md)\n- [Second](0002-second.md)\n",
    );
    git(dir.path(), &["add", "."]);
    git(dir.path(), &["commit", "-qm", "baseline"]);
    let base = head(dir.path());

    write(
        dir.path(),
        "docs/adr/README.md",
        "# ADR\n- [First](0001-first.md)\n- [Again](0001-first.md)\n- [Second](0002-second.md)\n",
    );
    git(dir.path(), &["add", "docs/adr/README.md"]);
    let staged = run(dir.path(), &["--staged"]);
    assert!(staged.status.success(), "{}", stderr(&staged));
    git(dir.path(), &["commit", "-qm", "duplicate index"]);
    let duplicate = head(dir.path());
    let range = run(dir.path(), &["--range", &base, &duplicate]);
    assert!(range.status.success(), "{}", stderr(&range));

    git(dir.path(), &["rm", "docs/adr/0002-second.md"]);
    let staged = run(dir.path(), &["--staged"]);
    assert!(
        stderr(&staged).contains("後継 ADR-0002 が存在しません"),
        "{}",
        stderr(&staged)
    );
    git(dir.path(), &["commit", "-qm", "remove successor"]);
    let removed = head(dir.path());
    let range = run(dir.path(), &["--range", &duplicate, &removed]);
    assert!(
        stderr(&range).contains("後継 ADR-0002 が存在しません"),
        "{}",
        stderr(&range)
    );
}

#[test]
fn tracked_checks_document_names_and_staged_limits_them_to_changed_paths() {
    let dir = island_repo(None);
    write(dir.path(), "docs/Bad_Name.md", "# Bad\n");
    git(dir.path(), &["add", "."]);
    let tracked = run(dir.path(), &["--tracked"]);
    assert_eq!(tracked.status.code(), Some(1), "{}", stderr(&tracked));
    assert!(stderr(&tracked).contains("docs/Bad_Name.md: [docs-name]"));

    git(dir.path(), &["commit", "-qm", "fixture"]);
    write(dir.path(), "README.md", "# 入口\n");
    git(dir.path(), &["add", "README.md"]);
    let staged = run(dir.path(), &["--staged"]);
    assert!(
        !stderr(&staged).contains("[docs-name]"),
        "{}",
        stderr(&staged)
    );

    write(dir.path(), "docs/Bad_Name.md", "# Changed\n");
    git(dir.path(), &["add", "docs/Bad_Name.md"]);
    let changed = run(dir.path(), &["--staged"]);
    assert_eq!(changed.status.code(), Some(1), "{}", stderr(&changed));
    assert!(
        stderr(&changed).contains("docs/Bad_Name.md: [docs-name]"),
        "{}",
        stderr(&changed)
    );
}

#[test]
fn document_names_allow_helpers_and_numeric_versions_only() {
    let dir = island_repo(None);
    write(dir.path(), "docs/releases/_template.md", "# Template\n");
    write(dir.path(), "docs/releases/0.1.144.md", "# Release\n");
    write(dir.path(), "docs/plans/herdr-0.9.0-wait.md", "# Plan\n");
    write(dir.path(), "docs/plans/SPEC.md", "# Spec\n");
    write(dir.path(), "docs/plans/alpha.beta.md", "# Bad\n");
    write(dir.path(), "docs/plans/0.1b.md", "# Bad version\n");
    git(dir.path(), &["add", "."]);
    let out = run(dir.path(), &["--tracked"]);
    let err = stderr(&out);
    for valid in ["_template.md", "0.1.144.md", "herdr-0.9.0-wait.md"] {
        assert!(!err.contains(&format!("{valid}: [docs-name]")), "{err}");
    }
    for invalid in ["SPEC.md", "alpha.beta.md", "0.1b.md"] {
        assert!(err.contains(&format!("{invalid}: [docs-name]")), "{err}");
    }
}

#[test]
fn tracked_accepts_a_large_docs_readme_with_valid_links() {
    let dir = island_repo(Some("https://github.com/owner/other.git"));
    let docs_readme = format!(
        "# docs\n\n[ADR](adr/README.md)\n\n{}\n",
        "index entry text ".repeat(400)
    );
    assert!(docs_readme.len() > 5_000);
    write(dir.path(), "docs/README.md", &docs_readme);
    git(dir.path(), &["add", "."]);
    let out = run(dir.path(), &["--tracked"]);
    assert!(out.status.success(), "{}", stderr(&out));
}

#[test]
fn tracked_accepts_an_unindexed_guide_but_checks_links() {
    let dir = island_repo(None);
    write(dir.path(), "docs/guides/z.md", "# Guide\n");
    git(dir.path(), &["add", "."]);
    let out = run(dir.path(), &["--tracked"]);
    assert!(out.status.success(), "{}", stderr(&out));

    write(
        dir.path(),
        "docs/guides/z.md",
        "# Guide\n\n[Missing](missing.md)\n",
    );
    git(dir.path(), &["add", "."]);
    let out = run(dir.path(), &["--tracked"]);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert!(stderr(&out).contains("missing.md"), "{}", stderr(&out));
}

#[test]
fn configured_indexes_are_all_required_only_for_the_matching_repo() {
    let origin = "https://github.com/example/site.git";
    let dir = island_repo(Some(origin));
    site_adrs(dir.path());
    write(
        dir.path(),
        "docs/README.md",
        "# docs\n[ADR](adr/README.md)\n[conventions](conventions/README.md)\n[design](design/README.md)\n",
    );
    write(
        dir.path(),
        "docs/conventions/README.md",
        "# conventions\n[workflow](site-production-workflow.md)\n",
    );
    write(
        dir.path(),
        "docs/design/README.md",
        "# design\n[page](site-page-plan.md)\n[animation](animation-stack-plan.md)\n",
    );
    for path in [
        "docs/conventions/site-production-workflow.md",
        "docs/design/site-page-plan.md",
        "docs/design/animation-stack-plan.md",
    ] {
        write(dir.path(), path, "# Document\n");
    }
    git(dir.path(), &["add", "."]);
    let out = run(dir.path(), &["--tracked"]);
    let err = stderr(&out);
    assert_eq!(out.status.code(), Some(1), "{err}");
    for path in [
        "docs/conventions/site-production-workflow.md",
        "docs/design/site-page-plan.md",
        "docs/design/animation-stack-plan.md",
    ] {
        assert!(err.contains(&format!("{path}: [index]")), "{err}");
    }

    // 上位索引から届いても、ADR 固有の索引が欠ければ違反になる。
    write(
        dir.path(),
        "docs/README.md",
        "# docs\n[ADR](adr/README.md)\n[0016](adr/0016-site-production-adr-tdd-workflow.md)\n[conventions](conventions/README.md)\n[design](design/README.md)\n",
    );
    write(
        dir.path(),
        "docs/adr/README.md",
        "# ADR\n- [0017](0017-animation-stack.md)\n",
    );
    git(dir.path(), &["add", "docs/README.md", "docs/adr/README.md"]);
    let adr = run(dir.path(), &["--tracked"]);
    assert!(
        stderr(&adr).contains("docs/adr/0016-site-production-adr-tdd-workflow.md: [index]"),
        "{}",
        stderr(&adr)
    );

    write(
        dir.path(),
        "docs/adr/README.md",
        "# ADR\n- [0016](0016-site-production-adr-tdd-workflow.md)\n- [0017](0017-animation-stack.md)\n",
    );
    git(dir.path(), &["add", "docs/adr/README.md"]);

    git(
        dir.path(),
        &[
            "remote",
            "set-url",
            "origin",
            "https://github.com/owner/other.git",
        ],
    );
    let other = run(dir.path(), &["--tracked"]);
    assert!(other.status.success(), "{}", stderr(&other));
}

#[test]
fn range_checks_a_configured_index_when_only_the_index_changes() {
    let dir = island_repo(Some("https://github.com/example/site.git"));
    site_adrs(dir.path());
    write(
        dir.path(),
        "docs/README.md",
        "# docs\n[ADR](adr/README.md)\n[conventions](conventions/README.md)\n[workflow](conventions/site-production-workflow.md)\n",
    );
    write(
        dir.path(),
        "docs/conventions/README.md",
        "# conventions\n[workflow](site-production-workflow.md)\n",
    );
    write(
        dir.path(),
        "docs/conventions/site-production-workflow.md",
        "# Workflow\n",
    );
    git(dir.path(), &["add", "."]);
    git(dir.path(), &["commit", "-qm", "base"]);
    let base = head(dir.path());

    write(
        dir.path(),
        "docs/README.md",
        "# docs\n[ADR](adr/README.md)\n[conventions](conventions/README.md)\n",
    );
    git(dir.path(), &["add", "docs/README.md"]);
    git(dir.path(), &["commit", "-qm", "head"]);
    let current = head(dir.path());
    let out = run(dir.path(), &["--range", &base, &current]);
    let err = stderr(&out);
    assert_eq!(out.status.code(), Some(1), "{err}");
    assert!(
        err.contains("docs/conventions/site-production-workflow.md: [index]"),
        "{err}"
    );
    assert!(err.contains("docs/README.md"), "{err}");
}

#[test]
fn tracked_checks_crlf_todo_limit_and_record_formats() {
    let dir = island_repo(None);
    let todo_prefix = "# TODO\r\n\r\n## 進行中\r\n\r\n- [ ] **項目**: ";
    let exact = format!(
        "{todo_prefix}{}\r\n",
        "x".repeat(36_000 - todo_prefix.len() - 2)
    );
    assert_eq!(exact.len(), 36_000);
    write(dir.path(), "TODO.md", &exact);
    write(
        dir.path(),
        "CHANGELOG.md",
        "# Changelog\r\n\r\n> 古い分は git 履歴に任せる。\r\n\r\n## 2026-09\r\n\r\n- **成果（2026-09-30）**: 要約。\r\n",
    );
    git(dir.path(), &["add", "."]);
    let valid = run(dir.path(), &["--tracked"]);
    assert!(valid.status.success(), "{}", stderr(&valid));

    write(dir.path(), "TODO.md", &format!("{exact}x"));
    git(dir.path(), &["add", "TODO.md"]);
    let over = run(dir.path(), &["--tracked"]);
    assert_eq!(over.status.code(), Some(1), "{}", stderr(&over));
    assert!(
        stderr(&over).contains("TODO.md: 容量上限を超えています 36001B > 36000B"),
        "{}",
        stderr(&over)
    );

    write(
        dir.path(),
        "TODO.md",
        "# TODO\r\n\r\n## 進行中\r\n\r\n- [x] **完了**\r\n",
    );
    write(
        dir.path(),
        "CHANGELOG.md",
        "# Changelog\r\n\r\n> 古い分は git 履歴に任せる。\r\n\r\n## 2026-09\r\n\r\n- **成果（2026-08-30）**: 要約。\r\n",
    );
    git(dir.path(), &["add", "TODO.md", "CHANGELOG.md"]);
    let invalid = run(dir.path(), &["--tracked"]);
    assert_eq!(invalid.status.code(), Some(1), "{}", stderr(&invalid));
    let err = stderr(&invalid);
    assert!(
        err.contains("TODO.md:5: [todo] TODO.md に完了済みの - [x]"),
        "{err}"
    );
    assert!(
        err.contains(
            "CHANGELOG.md:7: [changelog] 成果項目の日付の年月が見出し 2026-09 と一致しません"
        ),
        "{err}"
    );
}

#[test]
fn tracked_rejects_changelog_items_in_ascending_date_order() {
    let dir = island_repo(None);
    write(
        dir.path(),
        "CHANGELOG.md",
        "# Changelog\n\n> 古い分は git 履歴に任せる。\n\n## 2026-10\n\n- **先の成果（2026-10-03）**: 要約。\n- **後の成果（2026-10-04）**: 要約。\n",
    );
    git(dir.path(), &["add", "."]);

    let out = run(dir.path(), &["--tracked"]);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert!(
        stderr(&out)
            .contains("CHANGELOG.md:8: [changelog] 成果項目は月内で新しい日付から並べてください"),
        "{}",
        stderr(&out)
    );
}

#[test]
fn tracked_accepts_changelog_items_in_descending_or_same_date_order() {
    let dir = island_repo(None);
    write(
        dir.path(),
        "CHANGELOG.md",
        "# Changelog\n\n> 古い分は git 履歴に任せる。\n\n## 2026-10\n\n- **新しい成果（2026-10-04）**: 要約。\n- **同日の成果（2026-10-04）**: 要約。\n- **古い成果（2026-10-03）**: 要約。\n\n## 2026-09\n\n- **前月の成果（2026-09-30）**: 要約。\n",
    );
    git(dir.path(), &["add", "."]);

    let out = run(dir.path(), &["--tracked"]);
    assert!(out.status.success(), "{}", stderr(&out));
}

/// Markdown 以外の registry も index から読む（退役語の指定は repo ごと、検査は共通）。
#[test]
fn tracked_reads_the_retired_term_registry_from_the_index() {
    let dir = island_repo(None);
    write(
        dir.path(),
        "docs/agents/retired-identifiers.json",
        r#"[{"identifier": "/old-skill", "retiredOn": "2026-08-11", "reason": "改名した"}]"#,
    );
    write(dir.path(), "AGENTS.md", "# agents\n/old-skill を呼ぶ\n");
    git(dir.path(), &["add", "."]);
    let out = run(dir.path(), &["--tracked"]);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert!(
        stderr(&out).contains("AGENTS.md:2: [retired-term] 退役語 /old-skill があります"),
        "{}",
        stderr(&out)
    );
    // registry を tracked から外すと検査しない（手元の file は読まない）。
    git(
        dir.path(),
        &[
            "rm",
            "-q",
            "--cached",
            "docs/agents/retired-identifiers.json",
        ],
    );
    assert!(run(dir.path(), &["--tracked"]).status.success());
}

/// 既存の切れは staged に関係しなければ報告しない。見出しを消した commit は、触っていない文書の
/// link が切れることも報告する。
#[test]
fn staged_reports_only_links_touching_changed_paths() {
    let dir = repo(None);
    write(dir.path(), "old.md", "[x](missing.md)\n");
    write(dir.path(), "a.md", "[b](b.md#keep)\n");
    write(dir.path(), "b.md", "# keep\n");
    git(dir.path(), &["add", "."]);
    git(dir.path(), &["commit", "-qm", "init"]);

    let out = run(dir.path(), &["--staged"]);
    assert!(out.status.success(), "変更なし: {}", stderr(&out));

    write(dir.path(), "b.md", "# renamed\n");
    git(dir.path(), &["add", "b.md"]);
    let out = run(dir.path(), &["--staged"]);
    assert_eq!(out.status.code(), Some(1));
    let err = stderr(&out);
    assert!(
        err.contains("a.md:1: リンク先に見出しがありません -> b.md#keep"),
        "{err}"
    );
    assert!(!err.contains("old.md"), "{err}");
}

#[test]
fn removed_or_renamed_targets_report_unchanged_referrers_in_staged_and_range() {
    for operation in ["rm", "mv"] {
        let dir = repo(None);
        write(dir.path(), "a.md", "[b](b.md)\n");
        write(dir.path(), "b.md", "# b\n");
        write(dir.path(), "old.md", "[old](missing.md)\n");
        git(dir.path(), &["add", "."]);
        git(dir.path(), &["commit", "-qm", "base"]);
        let base = head(dir.path());

        if operation == "rm" {
            git(dir.path(), &["rm", "b.md"]);
        } else {
            git(dir.path(), &["mv", "b.md", "renamed.md"]);
        }
        let staged = run(dir.path(), &["--staged"]);
        assert_eq!(
            staged.status.code(),
            Some(1),
            "{operation}: {}",
            stderr(&staged)
        );
        let err = stderr(&staged);
        assert!(
            err.contains("a.md:1: リンク先が tracked にありません -> b.md"),
            "{err}"
        );
        assert!(!err.contains("old.md"), "{err}");

        git(dir.path(), &["commit", "-qm", operation]);
        let current = head(dir.path());
        let range = run(dir.path(), &["--range", &base, &current]);
        assert_eq!(
            range.status.code(),
            Some(1),
            "{operation}: {}",
            stderr(&range)
        );
        let err = stderr(&range);
        assert!(
            err.contains("a.md:1: リンク先が tracked にありません -> b.md"),
            "{err}"
        );
        assert!(!err.contains("old.md"), "{err}");
    }
}

#[test]
fn range_reports_changed_violations_but_not_existing_ones() {
    let dir = island_repo(None);
    write(dir.path(), "old.md", "[x](missing.md)\n");
    write(dir.path(), "docs/Bad_Name.md", "# bad\n");
    git(dir.path(), &["add", "."]);
    git(dir.path(), &["commit", "-qm", "base"]);
    let base = head(dir.path());

    write(dir.path(), "README.md", "# 入口\n[x](absent.md)\n");
    git(dir.path(), &["add", "README.md"]);
    git(dir.path(), &["commit", "-qm", "changed"]);
    let current = head(dir.path());
    let out = run(dir.path(), &["--range", &base, &current]);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    let err = stderr(&out);
    assert!(
        err.contains("README.md:2: リンク先が tracked にありません"),
        "{err}"
    );
    assert!(!err.contains("old.md"), "{err}");
    assert!(!err.contains("Bad_Name.md"), "{err}");
}

#[test]
fn range_with_missing_or_zero_base_checks_only_the_last_commit() {
    let dir = island_repo(None);
    write(dir.path(), "old.md", "[x](missing.md)\n");
    git(dir.path(), &["add", "."]);
    git(dir.path(), &["commit", "-qm", "initial"]);
    write(dir.path(), "README.md", "# 入口\n[x](absent.md)\n");
    git(dir.path(), &["add", "README.md"]);
    git(dir.path(), &["commit", "-qm", "latest"]);
    let current = head(dir.path());
    for base in [
        "0000000000000000000000000000000000000000",
        "ffffffffffffffffffffffffffffffffffffffff",
    ] {
        let out = run(dir.path(), &["--range", base, &current]);
        assert_eq!(out.status.code(), Some(1), "{base}: {}", stderr(&out));
        let err = stderr(&out);
        assert!(
            err.contains("README.md:2: リンク先が tracked にありません"),
            "{err}"
        );
        assert!(!err.contains("old.md"), "{err}");
    }
}

#[test]
fn range_of_root_commit_checks_its_added_files() {
    let dir = repo(None);
    write(dir.path(), "README.md", "[x](missing.md)\n");
    git(dir.path(), &["add", "."]);
    git(dir.path(), &["commit", "-qm", "initial"]);
    let current = head(dir.path());
    let out = run(
        dir.path(),
        &[
            "--range",
            "0000000000000000000000000000000000000000",
            &current,
        ],
    );
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert!(stderr(&out).contains("README.md:1: リンク先が tracked にありません"));
}

#[test]
fn range_reads_the_head_tree_and_reports_links_to_changed_targets() {
    let dir = island_repo(None);
    write(dir.path(), "docs/a.md", "[b](b.md#keep)\n");
    write(dir.path(), "docs/b.md", "# keep\n");
    git(dir.path(), &["add", "."]);
    git(dir.path(), &["commit", "-qm", "base"]);
    let base = head(dir.path());
    write(dir.path(), "docs/b.md", "# renamed\n");
    git(dir.path(), &["add", "docs/b.md"]);
    git(dir.path(), &["commit", "-qm", "head"]);
    let current = head(dir.path());

    // index には修正済み本文があるが、range は head の tree を読む。
    write(dir.path(), "docs/b.md", "# keep\n");
    git(dir.path(), &["add", "docs/b.md"]);
    let out = run(dir.path(), &["--range", &base, &current]);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert!(stderr(&out).contains("docs/a.md:1: リンク先に見出しがありません"));
}

/// pre-commit が渡す一時 index を読む。git dir の外の index は拒否する。
#[test]
fn staged_reads_an_explicit_index_file_inside_the_git_dir() {
    let dir = repo(None);
    write(dir.path(), "a.md", "# a\n");
    git(dir.path(), &["add", "."]);
    git(dir.path(), &["commit", "-qm", "init"]);
    write(dir.path(), "a.md", "[x](missing.md)\n");

    let index = dir.path().join(".git/next-index.lock");
    let mut command = Command::new("git");
    develop_core::strip_git_env(&mut command);
    // 新しい index は空から始まるので、scope 表の写しも入れる。
    let out = command
        .args(["add", "a.md", "config/island-docs-scopes.json"])
        .env("GIT_INDEX_FILE", &index)
        .env("GIT_DIR", dir.path().join(".git"))
        .env("GIT_WORK_TREE", dir.path())
        .current_dir(dir.path())
        .output()
        .expect("git add");
    assert!(out.status.success());
    // 通常の index は変えていないので、明示しなければ変更は見えない。
    let default = run(dir.path(), &["--staged"]);
    assert!(default.status.success(), "{}", stderr(&default));

    let explicit = run(
        dir.path(),
        &["--staged", "--index-file", index.to_str().expect("utf8")],
    );
    assert_eq!(explicit.status.code(), Some(1), "{}", stderr(&explicit));
    assert!(stderr(&explicit).contains("a.md:1: リンク先が tracked にありません -> missing.md"));

    let outside = tempfile::NamedTempFile::new().expect("outside index");
    let rejected = run(
        dir.path(),
        &[
            "--staged",
            "--index-file",
            outside.path().to_str().expect("utf8"),
        ],
    );
    assert_eq!(rejected.status.code(), Some(2));
    assert!(
        stderr(&rejected).contains("git dir の下"),
        "{}",
        stderr(&rejected)
    );
}

/// 上限は共通の定数表で決まり、repo に置いた設定 file は読まない（spec の scenario）。エージェント向け入口文書の
/// 上限は repo によらず同じ（2026-09-30 決定）。
#[test]
fn limits_follow_the_island_table_and_ignore_repository_settings() {
    for origin in [
        Some("https://github.com/owner/other.git"),
        Some("git@github.com:owner/sample.git"),
        None,
    ] {
        let dir = repo(origin);
        write(dir.path(), "AGENTS.md", &"x".repeat(12_001));
        write(
            dir.path(),
            ".develop-tools.json",
            r#"{"docs":{"limits":{"AGENTS.md":100000}}}"#,
        );
        git(dir.path(), &["add", "."]);
        let out = run(dir.path(), &["--tracked"]);
        assert_eq!(out.status.code(), Some(1), "{origin:?}");
        assert!(
            stderr(&out).contains("AGENTS.md: 容量上限を超えています 12001B > 12000B"),
            "{origin:?}: {}",
            stderr(&out)
        );
    }

    // 上限ちょうどは通る。
    let dir = island_repo(Some("https://github.com/owner/other.git"));
    write(dir.path(), "AGENTS.md", &"x".repeat(12_000));
    git(dir.path(), &["add", "."]);
    assert!(run(dir.path(), &["--tracked"]).status.success());
}

/// 共通の管理区画は `AGENTS.md` の容量に数えない（2026-10-11 決定）。配布先は区画を
/// 削れないので、上限は repo の自前の本文だけに掛ける。
#[test]
fn the_distributed_block_is_not_counted_toward_the_agents_limit() {
    use develop_core::managed_block::{self, AGENTS_MD};

    let with_block = |own: usize| {
        let own = "x".repeat(own - 1) + "\n";
        let plan = managed_block::plan(AGENTS_MD, b"### 3.1 purpose\nkeep\n", own.as_bytes(), None)
            .expect("plan");
        String::from_utf8(plan.updated_target().to_vec()).expect("utf8")
    };
    // 追加時に補う空行 1 byte は自前の本文に数えるので、自前 11,999B + 空行でちょうど上限。
    let at_limit = with_block(11_999);
    assert!(at_limit.len() > 12_000);
    let dir = island_repo(None);
    write(dir.path(), "AGENTS.md", &at_limit);
    git(dir.path(), &["add", "."]);
    let out = run(dir.path(), &["--tracked"]);
    assert!(out.status.success(), "{}", stderr(&out));

    // 自前の本文が 1 byte 超えれば、区画を除いた値で報告する。
    write(dir.path(), "AGENTS.md", &with_block(12_000));
    git(dir.path(), &["add", "."]);
    let out = run(dir.path(), &["--tracked"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        stderr(&out).contains("AGENTS.md: 容量上限を超えています 12001B > 12000B"),
        "{}",
        stderr(&out)
    );

    // 同じ区画の本文を変更しても、BEGIN / END で除外する。
    let edited = at_limit.replace("keep", "KEEP");
    write(dir.path(), "AGENTS.md", &edited);
    git(dir.path(), &["add", "."]);
    let out = run(dir.path(), &["--tracked"]);
    assert!(out.status.success(), "{}", stderr(&out));
}

/// 今の目印でない区画は、配った区画として除かず、ふつうの本文として容量に数える
/// （publish-develop-tools design §1.2 の 4）。
#[test]
fn a_block_in_another_namespace_is_counted_toward_the_agents_limit() {
    use develop_core::managed_block::{self, AGENTS_MD};

    let own = "x".repeat(11_998) + "\n";
    let current = managed_block::plan(AGENTS_MD, b"### 3.1 purpose\nkeep\n", own.as_bytes(), None)
        .expect("plan");
    let current = String::from_utf8(current.updated_target().to_vec()).expect("utf8");
    assert_eq!(
        island_docs::check::limited_bytes("AGENTS.md", current.as_bytes()),
        12_000
    );
    let other = current.replace("develop-tools:AGENTS.md", "prior-tools:AGENTS.md");
    assert_eq!(
        island_docs::check::limited_bytes("AGENTS.md", other.as_bytes()),
        other.len()
    );
    let dir = island_repo(None);
    write(dir.path(), "AGENTS.md", &other);
    git(dir.path(), &["add", "."]);
    let out = run(dir.path(), &["--tracked"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        stderr(&out).contains(&format!(
            "AGENTS.md: 容量上限を超えています {}B > 12000B",
            other.len()
        )),
        "{}",
        stderr(&out)
    );
}

fn binary_version() -> String {
    let out = Command::new(BIN)
        .arg("--version")
        .output()
        .expect("version");
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(out.stderr.is_empty(), "{}", stderr(&out));
    let version = String::from_utf8(out.stdout).expect("utf8");
    let version = version.trim();
    assert_eq!(version, env!("CARGO_PKG_VERSION"));
    version.to_owned()
}

fn parse_version(raw: &str) -> [u64; 3] {
    let mut parts = raw.split('.');
    let version = [
        parts.next().expect("major").parse().expect("major"),
        parts.next().expect("minor").parse().expect("minor"),
        parts.next().expect("patch").parse().expect("patch"),
    ];
    assert!(parts.next().is_none(), "{raw}");
    version
}

fn format_version(version: [u64; 3]) -> String {
    format!("{}.{}.{}", version[0], version[1], version[2])
}

/// 固定版より手元が新しい（無言になる）比較相手。`0.0.0` にはより古い版が無い。
fn older_than(version: [u64; 3]) -> String {
    if version[2] > 0 {
        format_version([version[0], version[1], version[2] - 1])
    } else if version[1] > 0 {
        format_version([version[0], version[1] - 1, 0])
    } else {
        assert!(version[0] > 0, "0.0.0 has no older pin");
        format_version([version[0] - 1, 0, 0])
    }
}

fn assert_silent_success(out: &Output) {
    assert!(out.status.success(), "{}", stderr(out));
    assert!(
        out.stdout.is_empty(),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert!(stderr(out).is_empty(), "{}", stderr(out));
}

/// `--version` はこの binary の workspace 版だけを出す。
#[test]
fn version_flag_prints_this_binary_version() {
    let version = binary_version();
    assert!(parse_version(&version)[0] < 100, "{version}");
}

/// 移した置き場の固定 file も読み、新旧の両方があれば版の案内ではなく置き場の重複として止める。
#[test]
fn check_local_version_reads_the_moved_pin_and_stops_on_both() {
    let local = binary_version();
    let parsed = parse_version(&local);
    let newer_pin = format_version([parsed[0], parsed[1], parsed[2] + 1]);
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir(dir.path().join(".config")).expect("config dir");
    std::fs::write(
        dir.path().join(".config/develop-tools.json"),
        format!(r#"{{"version":"{newer_pin}"}}"#),
    )
    .expect("pin");
    let out = run(dir.path(), &["--check-local-version"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(stderr(&out).contains(&newer_pin), "{}", stderr(&out));

    std::fs::write(dir.path().join(".develop-tools.json"), "{}").expect("legacy pin");
    let out = run(dir.path(), &["--check-local-version"]);
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
    assert!(
        stderr(&out).contains("manifest_duplicated"),
        "{}",
        stderr(&out)
    );
}

/// 置き場を調べられない（`.config/` を読めない）だけなら、重複ではないので止めない。
#[cfg(unix)]
#[test]
fn check_local_version_stays_silent_when_the_lookup_cannot_read() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().expect("tempdir");
    let config = dir.path().join(".config");
    std::fs::create_dir(&config).expect("config dir");
    std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o000)).expect("chmod");
    let out = run(dir.path(), &["--check-local-version"]);
    std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o755)).expect("restore");
    assert_silent_success(&out);
}

/// 古いときだけ警告し、同じ・新しい・版不明・固定 file 不在でも exit 0 のまま止める。
#[test]
fn check_local_version_warns_only_when_older_and_never_fails() {
    let local = binary_version();
    let parsed = parse_version(&local);
    let newer_pin = format_version([parsed[0], parsed[1], parsed[2] + 1]);
    let dir = tempfile::tempdir().expect("tempdir");
    fs::create_dir_all(dir.path().join(".config")).expect("config dir");
    let pin = dir.path().join(".config/develop-tools.json");

    assert_silent_success(&run(dir.path(), &["--check-local-version"]));

    for body in [
        "not-json",
        "{}",
        r#"{"version":"bad"}"#,
        r#"{"version":"1.2"}"#,
        r#"{"version":"01.2.3"}"#,
    ] {
        fs::write(&pin, body).expect("pin");
        assert_silent_success(&run(dir.path(), &["--check-local-version"]));
    }

    fs::write(&pin, format!(r#"{{"version":"{local}","sha256":{{}}}}"#)).expect("pin");
    assert_silent_success(&run(dir.path(), &["--check-local-version"]));

    let older_pin = older_than(parsed);
    fs::write(&pin, format!(r#"{{"version":"{older_pin}"}}"#)).expect("pin");
    assert_silent_success(&run(dir.path(), &["--check-local-version"]));

    fs::write(&pin, format!(r#"{{"version":"{newer_pin}"}}"#)).expect("pin");
    let out = run(dir.path(), &["--check-local-version"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(out.stdout.is_empty());
    let text = stderr(&out);
    assert!(text.contains(&local), "{text}");
    assert!(text.contains(&newer_pin), "{text}");
    assert!(text.contains("入れ直して"), "{text}");
    assert!(!text.contains("版を確認できません"), "{text}");
}

/// 旧形式の pin は上の test が持つ。足した欄は版の読み取りを変えない。
#[test]
fn check_local_version_skips_fields_added_beside_the_version() {
    let local = binary_version();
    let parsed = parse_version(&local);
    let newer_pin = format_version([parsed[0], parsed[1], parsed[2] + 1]);
    let dir = tempfile::tempdir().expect("tempdir");
    fs::create_dir_all(dir.path().join(".config")).expect("config dir");
    let pin = dir.path().join(".config/develop-tools.json");
    let with_added_fields = |version: &str| {
        format!(
            r#"{{"version":"{version}","sha256":{{}},"integrationBranch":"develop","release":{{"versionFiles":[]}}}}"#
        )
    };

    fs::write(&pin, with_added_fields(&local)).expect("pin");
    assert_silent_success(&run(dir.path(), &["--check-local-version"]));

    fs::write(&pin, with_added_fields(&newer_pin)).expect("pin");
    let out = run(dir.path(), &["--check-local-version"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(out.stdout.is_empty());
    let text = stderr(&out);
    assert!(text.contains(&local), "{text}");
    assert!(text.contains(&newer_pin), "{text}");
    assert!(text.contains("入れ直して"), "{text}");
}

const COMPACT_CHANGELOG: &str = "# Changelog\n> 古い分は git 履歴に任せる。\n\n## 2026-11\n- **成果（2026-11-05/v1.2.3）**: 要約\n";

#[test]
fn english_changelog_uses_language_from_tracked_manifest() {
    let dir = island_repo(Some("https://github.com/example/island.git"));
    write(
        dir.path(),
        ".config/develop-tools.json",
        r#"{"release":{"notes":{"mode":"changelog-section","language":"en"}}}"#,
    );
    write(
        dir.path(),
        "CHANGELOG.md",
        "# Changelog\n> Older entries remain in git history.\n\n## 2026-11\n- **Docs (2026-11-09, setup (fast))**: Clarifies setup.\n",
    );
    git(dir.path(), &["add", "."]);
    write(dir.path(), ".config/develop-tools.json", "{}");
    let out = run(dir.path(), &["--tracked"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
}

#[test]
fn tracked_accepts_version_subsections_and_summaries_in_both_languages() {
    for (language, item) in [
        (
            "en",
            "- **Stop (2026-11-09/[v1.2.3](https://github.com/example/island/releases/tag/v1.2.3))**: Fix: shares a deadline.",
        ),
        (
            "ja",
            "- **停止（2026-11-09/[v1.2.3](https://github.com/example/island/releases/tag/v1.2.3)）**: 期限を共有する。",
        ),
    ] {
        let dir = island_repo(Some("https://github.com/example/island.git"));
        write(
            dir.path(),
            ".config/develop-tools.json",
            &format!(
                r#"{{"release":{{"changelogStamp":true,"notes":{{"mode":"changelog-section","language":"{language}"}}}}}}"#
            ),
        );
        write(
            dir.path(),
            "CHANGELOG.md",
            &format!(
                "# Changelog\n> Older entries remain in git history.\n\n## 2026-11\n\n### 1.2.3 (2026-11-09)\n\nSummary for this release.\n\n{item}\n\n### 1.2.2 (2026-11-01)\n\nOlder summary.\n"
            ),
        );
        git(dir.path(), &["add", "."]);
        let out = run(dir.path(), &["--tracked"]);
        assert_eq!(out.status.code(), Some(0), "{language}: {}", stderr(&out));
    }
}

#[test]
fn tracked_accepts_mixed_release_tag_prefix_links() {
    let dir = island_repo(Some("https://github.com/example/island.git"));
    write(
        dir.path(),
        ".config/develop-tools.json",
        r#"{"release":{"changelogStamp":true,"notes":{"mode":"changelog-section","language":"ja"}}}"#,
    );
    write(
        dir.path(),
        "CHANGELOG.md",
        "# Changelog\n> 古い分は git 履歴に任せる。\n\n## 2026-11\n\n### 1.2.3 (2026-11-09)\n\nSummary.\n\n- **旧リンク（2026-11-09/[v1.2.3](https://github.com/example/island/releases/tag/v1.2.3)）**: 旧版。\n- **新リンク（2026-11-09/[release-1.2.3](https://github.com/example/island/releases/tag/release-1.2.3)）**: 新版。\n- **短い刻印（2026-11-09/v1.2.3）**: 履歴。\n",
    );
    git(dir.path(), &["add", "."]);
    let out = run(dir.path(), &["--tracked"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
}

#[test]
fn tracked_rejects_version_subsection_month_and_stamp_mismatches() {
    for (heading, marker, expected) in [
        ("### 1.2.3 (2026-10-09)", "v1.2.3", "版小節の日付"),
        ("### 1.2.3 (2026-11-09)", "v1.2.2", "版小節の版"),
        ("### 1.2.3 (2026-11-09)", "⏳", "版小節の版"),
    ] {
        let dir = island_repo(Some("https://github.com/example/island.git"));
        write(
            dir.path(),
            ".config/develop-tools.json",
            r#"{"release":{"changelogStamp":true,"notes":{"mode":"changelog-section","language":"en"}}}"#,
        );
        write(
            dir.path(),
            "CHANGELOG.md",
            &format!(
                "# Changelog\n> Older entries remain in git history.\n\n## 2026-11\n\n{heading}\n\nSummary.\n\n- **Stop (2026-11-09/{marker})**: Shares a deadline.\n"
            ),
        );
        git(dir.path(), &["add", "."]);
        let out = run(dir.path(), &["--tracked"]);
        assert_eq!(
            out.status.code(),
            Some(1),
            "{heading} / {marker}: {}",
            stderr(&out)
        );
        assert!(stderr(&out).contains(expected), "{}", stderr(&out));
    }
}

#[test]
fn changelog_shape_follows_tracked_manifest_snapshot() {
    for (manifest, compact, expected) in [
        (Some(r#"{"release":{"changelogStamp":true}}"#), true, 0),
        (Some(r#"{"release":{"changelogStamp":true}}"#), false, 1),
        (None, true, 1),
        (Some("{}"), false, 0),
        (Some("not JSON"), true, 2),
    ] {
        let dir = island_repo(Some("https://github.com/example/island.git"));
        if compact {
            write(dir.path(), "CHANGELOG.md", COMPACT_CHANGELOG);
        }
        if let Some(source) = manifest {
            write(dir.path(), ".config/develop-tools.json", source);
        }
        git(dir.path(), &["add", "."]);
        write(
            dir.path(),
            ".config/develop-tools.json",
            "broken working tree",
        );
        let out = run(dir.path(), &["--tracked"]);
        assert_eq!(
            out.status.code(),
            Some(expected),
            "{manifest:?}: {}",
            stderr(&out)
        );
    }
}

#[test]
fn changelog_shape_follows_range_end_manifest_not_index() {
    let dir = island_repo(Some("https://github.com/example/island.git"));
    write(dir.path(), ".config/develop-tools.json", "{}");
    git(dir.path(), &["add", "."]);
    git(
        dir.path(),
        &["-c", "commit.gpgsign=false", "commit", "-qm", "base"],
    );
    let base = head(dir.path());
    write(
        dir.path(),
        ".config/develop-tools.json",
        r#"{"release":{"changelogStamp":true}}"#,
    );
    write(dir.path(), "CHANGELOG.md", COMPACT_CHANGELOG);
    git(dir.path(), &["add", "."]);
    git(
        dir.path(),
        &["-c", "commit.gpgsign=false", "commit", "-qm", "compact"],
    );
    let end = head(dir.path());
    write(dir.path(), ".config/develop-tools.json", "{}");
    git(dir.path(), &["add", "."]);
    let out = run(dir.path(), &["--range", &base, &end]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
}

fn commit_link(sha: &str) -> String {
    format!("[{sha}](https://github.com/example/small/commit/{sha})")
}

fn stage_commit_link(dir: &Path, suffix: &str) {
    write(
        dir,
        "CHANGELOG.md",
        &format!(
            "# Changelog\n\n> 古い分は git 履歴に任せる。\n\n## 2026-09\n\n- **成果（2026-09-30）**: 要約。 {suffix}\n"
        ),
    );
    git(dir, &["add", "CHANGELOG.md"]);
}

fn linked_repo() -> tempfile::TempDir {
    linked_repo_format("sha1")
}

fn linked_repo_format(format: &str) -> tempfile::TempDir {
    // このtest群で作ったfixtureだけをTempDirのdropで回収する。
    let dir = tempfile::Builder::new()
        .prefix("develop-meta-link-")
        .tempdir()
        .unwrap();
    git(
        dir.path(),
        &[
            "init",
            "-q",
            "-b",
            "main",
            &format!("--object-format={format}"),
        ],
    );
    git(
        dir.path(),
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/example/small",
        ],
    );
    let scopes =
        fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/scope-fixture.json"))
            .unwrap();
    write(dir.path(), "config/island-docs-scopes.json", &scopes);
    for (path, text) in [
        ("README.md", "# 入口\n"),
        ("AGENTS.md", "# agents\n"),
        ("CLAUDE.md", "# claude\n"),
        ("CONTEXT.md", "# context\n"),
        ("docs/README.md", "# docs\n\n[ADR](adr/README.md)\n"),
        ("docs/adr/README.md", "# ADR\n"),
        (
            "TODO.md",
            "# TODO\n\n## 進行中\n\n- [ ] **項目**。現在地。\n",
        ),
    ] {
        write(dir.path(), path, text);
    }
    stage_commit_link(dir.path(), "通常の記録。");
    git(dir.path(), &["add", "."]);
    git(dir.path(), &["commit", "-qm", "base"]);
    dir
}

fn assert_link_failure(dir: &Path, args: &[&str], problem: &str) {
    let out = run(dir, args);
    assert!(
        !out.status.success(),
        "link should fail ({problem}): {}",
        stderr(&out)
    );
    assert!(stderr(&out).contains(problem), "{}", stderr(&out));
}

#[test]
fn commit_links_local_staged_then_integration_ci_and_snapshot_boundaries() {
    let dir = linked_repo();
    let d = dir.path();
    let base = head(d);
    git(d, &["checkout", "-qb", "work"]);
    // 宣言のintegrationBranchは祖先検査の基準を上書きしない。
    write(
        d,
        ".config/develop-tools.json",
        r#"{"version":"0.1.0","sha256":{},"integrationBranch":"missing-integration","release":{"versionFiles":[]}}"#,
    );
    write(d, "implementation", "implemented");
    git(d, &["add", "."]);
    git(d, &["commit", "-qm", "implementation"]);
    let implementation = head(d);
    stage_commit_link(d, &commit_link(&implementation[..7]));
    // 統合先はまだbase。indexだけを読み、working treeの壊れたlinkは見ない。
    write(d, "CHANGELOG.md", "broken working tree");
    for mode in ["--staged", "--tracked"] {
        let out = run(d, &[mode]);
        assert!(out.status.success(), "{}", stderr(&out));
    }
    git(d, &["commit", "-qm", "record"]);
    let record = head(d);
    git(d, &["restore", "CHANGELOG.md"]);
    git(d, &["checkout", "-q", "main"]);
    // rangeは現在のHEAD/indexではなくhead treeとその履歴を見る。
    let out = run(d, &["--range", &base, &record]);
    assert!(out.status.success(), "{}", stderr(&out));
    git(d, &["merge", "--ff-only", "work"]);
    let out = run(d, &["--tracked"]);
    assert!(out.status.success(), "{}", stderr(&out));
    // HEADに無い対象をindexへ置くとstaged/trackedは拒否する。
    git(d, &["checkout", "-q", "-b", "other", &base]);
    stage_commit_link(d, &commit_link(&implementation));
    for mode in ["--staged", "--tracked"] {
        assert_link_failure(d, &[mode], "祖先");
    }
}

#[test]
fn commit_links_accept_an_ancestor_with_a_newer_commit_date() {
    let repo = linked_repo();
    let root = repo.path();
    git(root, &["config", "core.commitGraph", "false"]);
    let commit_at = |date: &str| {
        let mut command = Command::new("git");
        develop_core::strip_git_env(&mut command);
        let output = command
            .current_dir(root)
            .env("GIT_AUTHOR_DATE", date)
            .env("GIT_COMMITTER_DATE", date)
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "core.hooksPath=/dev/null",
                "commit",
                "--allow-empty",
                "-qm",
                date,
            ])
            .output()
            .unwrap();
        assert!(output.status.success(), "{}", stderr(&output));
    };
    commit_at("@1700000000 +0000");
    commit_at("@1700000100 +0000");
    let ancestor = head(root);
    for offset in 1..=10 {
        commit_at(&format!("@{} +0000", 1600000000 + offset));
    }

    git(root, &["merge-base", "--is-ancestor", &ancestor, "HEAD"]);
    stage_commit_link(root, &commit_link(&ancestor));
    let output = run(root, &["--staged"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
}

#[test]
fn commit_links_reject_other_branch_rewritten_history_and_cherry_pick_source() {
    let dir = linked_repo();
    let d = dir.path();
    let base = head(d);
    git(d, &["checkout", "-qb", "source"]);
    write(d, "implementation", "implemented");
    git(d, &["add", "."]);
    git(d, &["commit", "-qm", "implementation"]);
    let source = head(d);
    // 旧Iをsourceで保持し、新しい統合履歴A→Jを作る。実repoのrefは動かさない。
    git(d, &["checkout", "-q", "main"]);
    write(d, "other-change", "diverged");
    git(d, &["add", "."]);
    git(d, &["commit", "-qm", "new integration history"]);
    stage_commit_link(d, &commit_link(&source));
    git(d, &["commit", "-qm", "record removed commit"]);
    let rewritten = head(d);
    assert_link_failure(d, &["--tracked"], "祖先");

    assert_link_failure(d, &["--range", &base, &rewritten], "祖先");
    git(d, &["cherry-pick", &source]);
    let picked = head(d);
    assert_ne!(source, picked);
    assert_link_failure(d, &["--tracked"], "祖先");
    stage_commit_link(d, &commit_link(&picked));
    let out = run(d, &["--staged"]);
    assert!(out.status.success(), "{}", stderr(&out));
    // head treeは元OIDのままなので、indexの修正ではrangeを隠せない。
    assert_link_failure(d, &["--range", &base, &rewritten], "祖先");
}

#[test]
fn commit_links_only_validate_the_first_line_suffix() {
    let dir = linked_repo();
    let d = dir.path();
    write(
        d,
        "docs/adr/0033-example.md",
        "---\nstatus: accepted\ndate: 2026-09-30\n---\n\n# ADR-0033: Example\n\nChosen option: A\n\n- Good: A\n- Bad: B\n- Neutral: C\n",
    );
    write(
        d,
        "docs/adr/README.md",
        "# ADR\n\n- [0033](0033-example.md)\n",
    );
    write(d, "docs/evaluation.md", "# 観測評価\n");
    write(
        d,
        "docs/README.md",
        "# docs\n\n[ADR](adr/README.md) [観測評価](evaluation.md)\n",
    );
    git(d, &["add", "."]);
    for reference in [
        "[0033](docs/adr/0033-example.md)",
        "[40705334273](https://github.com/owner/repo/actions/runs/40705334273)",
        "[b0fa456d](https://github.com/owner/repo/commit/b0fa456d)、[観測評価](docs/evaluation.md)）。",
        "通常の記録。\n  [b0fa456d](https://github.com/owner/repo/commit/b0fa456d)",
    ] {
        stage_commit_link(d, reference);
        let out = run(d, &["--staged"]);
        assert!(out.status.success(), "{reference}: {}", stderr(&out));
    }
}

#[test]
fn commit_links_require_origin_identity_and_canonical_syntax() {
    let dir = linked_repo();
    let d = dir.path();
    let oid = head(d);
    for (suffix, problem) in [
        (
            commit_link(&oid).replace("example/small", "other/repo"),
            "origin",
        ),
        (commit_link("123"), "形式"),
        (format!("[{oid}](../commit/{oid})"), "形式"),
        (
            commit_link(&oid).replace(&format!("[{oid}]"), "[abcdef0]"),
            "形式",
        ),
    ] {
        stage_commit_link(d, &suffix);
        assert_link_failure(d, &["--staged"], problem);
    }
    stage_commit_link(d, &commit_link(&oid));
    git(d, &["remote", "remove", "origin"]);
    assert_link_failure(d, &["--tracked"], "origin");
    // originが無くてもlink無しは従来どおり。
    stage_commit_link(d, "通常の記録。");
    let out = run(d, &["--tracked"]);
    assert!(out.status.success(), "{}", stderr(&out));
}

fn write_git_object(dir: &Path, text: &str) -> String {
    use std::io::Write;
    use std::process::Stdio;
    let mut child = develop_core::git(dir)
        .args(["hash-object", "-w", "--stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(text.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

#[test]
fn commit_links_batch_git_calls_without_resolving_ref_names() {
    use std::os::unix::fs::PermissionsExt;

    let repo = linked_repo();
    let d = repo.path();
    let basis = head(d);
    let previous = write_git_object(d, "changelog-prefix-16584");
    let other = write_git_object(d, "changelog-prefix-26430");
    let prefix = &previous[..7];
    assert_eq!(prefix, &other[..7]);
    git(d, &["tag", prefix, &previous]);
    write(
        d,
        "CHANGELOG.md",
        &format!(
            "# Changelog\n\n> 古い分は git 履歴に任せる。\n\n## 2026-09\n\n- **成果（2026-09-30）**: 要約。 {}\n- **成果（2026-09-30）**: 要約。 {}\n",
            commit_link(prefix),
            commit_link(&basis),
        ),
    );
    git(d, &["add", "CHANGELOG.md"]);

    write(
        d,
        "shim/git",
        "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$DOCS_TEST_TRACE\"\nif [ \"${DOCS_TEST_FAIL_REV_LIST:-0}\" = 1 ] && [ \"$1\" = rev-list ]; then exit 3; fi\nPATH=$DOCS_TEST_PATH exec git \"$@\"\n",
    );
    fs::set_permissions(d.join("shim/git"), fs::Permissions::from_mode(0o755)).unwrap();
    let path = std::env::var_os("PATH").unwrap_or_default();
    let trace = d.join("git-trace");
    let mut command = Command::new(BIN);
    develop_core::strip_git_env(&mut command);
    command
        .arg("--tracked")
        .current_dir(d)
        .env("DOCS_TEST_PATH", &path)
        .env("DOCS_TEST_TRACE", &trace)
        .env(
            "PATH",
            std::env::join_paths(
                std::iter::once(d.join("shim")).chain(std::env::split_paths(&path)),
            )
            .unwrap(),
        );
    let output = command.output().unwrap();
    assert_eq!(output.status.code(), Some(1), "{}", stderr(&output));
    assert_eq!(
        stderr(&output),
        "develop-docs-check: CHANGELOG.md:7: [changelog] commit link の object を一意に解決できません（曖昧なprefix）\ndevelop-docs-check: 1 件の問題があります\n",
    );
    let calls = fs::read_to_string(trace).unwrap();
    for operation in [
        "--disambiguate=",
        "cat-file --batch-check=",
        "rev-list --not",
    ] {
        assert_eq!(
            calls
                .lines()
                .filter(|line| line.contains(operation))
                .count(),
            1,
            "{operation}: {calls}"
        );
    }
    assert!(!calls.contains("merge-base --is-ancestor"), "{calls}");

    let fallback = command
        .env("DOCS_TEST_FAIL_REV_LIST", "1")
        .output()
        .unwrap();
    assert_eq!(fallback.status.code(), output.status.code());
    assert_eq!(fallback.stdout, output.stdout);
    assert_eq!(fallback.stderr, output.stderr);
    let calls = fs::read_to_string(d.join("git-trace")).unwrap();
    assert!(calls.contains("merge-base --is-ancestor"), "{calls}");
}

#[test]
fn commit_link_diagnostics_follow_changelog_order_and_keep_cli_exit_codes() {
    let dir = linked_repo();
    let d = dir.path();
    let basis = head(d);
    stage_commit_link(d, &commit_link(&basis));
    let accepted = run(d, &["--tracked"]);
    assert_eq!(accepted.status.code(), Some(0), "{}", stderr(&accepted));

    git(d, &["checkout", "-qb", "other"]);
    git(d, &["commit", "--allow-empty", "-qm", "other history"]);
    let non_ancestor = head(d);
    git(d, &["checkout", "-q", "main"]);
    git(d, &["tag", "-a", "annotated", "-m", "tag"]);
    let tag = develop_core::git(d)
        .args(["rev-parse", "refs/tags/annotated"])
        .output()
        .unwrap();
    assert!(tag.status.success(), "{}", stderr(&tag));
    let tag = String::from_utf8(tag.stdout).unwrap();
    // These two SHA-1 blobs share a seven-character prefix.
    let a = write_git_object(d, "changelog-prefix-16584");
    let b = write_git_object(d, "changelog-prefix-26430");
    assert_ne!(a, b);
    assert_eq!(&a[..7], &b[..7]);

    let mut changelog =
        String::from("# Changelog\n\n> 古い分は git 履歴に任せる。\n\n## 2026-09\n\n");
    for oid in [&non_ancestor, &a[..7], tag.trim(), "0000000", &a, &basis] {
        changelog.push_str(&format!(
            "- **成果（2026-09-30）**: 要約。 {}\n",
            commit_link(oid)
        ));
    }
    write(d, "CHANGELOG.md", &changelog);
    git(d, &["add", "CHANGELOG.md"]);

    let assert_findings = |reasons: &[&str]| {
        let output = run(d, &["--tracked"]);
        assert_eq!(output.status.code(), Some(1), "{}", stderr(&output));
        assert!(output.stdout.is_empty());
        let mut expected = String::new();
        for (index, reason) in reasons.iter().enumerate() {
            expected.push_str(&format!(
                "develop-docs-check: CHANGELOG.md:{}: [changelog] {reason}\n",
                index + 7
            ));
        }
        expected.push_str(&format!(
            "develop-docs-check: {} 件の問題があります\n",
            reasons.len()
        ));
        assert_eq!(stderr(&output), expected);
    };
    assert_findings(&[
        "commit link が検査対象 commit の祖先ではありません",
        "commit link の object を一意に解決できません（曖昧なprefix）",
        "commit link は commit 型の object を指してください",
        "commit link の object を一意に解決できません（未取得または不明）",
        "commit link は commit 型の object を指してください",
    ]);

    write(d, ".git/shallow", &format!("{basis}\n"));
    assert_findings(
        &["commit link は shallow repository では検査できません（full historyが必要です）"; 6],
    );
}

#[test]
fn commit_links_fail_closed_in_shallow_and_unborn_but_no_link_still_passes() {
    let dir = linked_repo();
    let d = dir.path();
    let oid = head(d);
    // fixture自身だけをshallow境界にする。fetchや実remoteへの通信は行わない。
    write(d, ".git/shallow", &format!("{oid}\n"));
    stage_commit_link(d, &commit_link(&oid));
    assert_link_failure(d, &["--tracked"], "shallow");
    stage_commit_link(d, "通常の記録。");
    let out = run(d, &["--tracked"]);
    assert!(out.status.success(), "{}", stderr(&out));
    git(d, &["checkout", "--orphan", "unborn"]);
    stage_commit_link(d, &commit_link(&oid));
    assert_link_failure(d, &["--staged"], "HEAD");
    stage_commit_link(d, "通常の記録。");
    let out = run(d, &["--staged"]);
    assert!(out.status.success(), "{}", stderr(&out));
}

#[test]
fn commit_links_accept_origin_case_and_explicit_index_only() {
    let dir = linked_repo();
    let d = dir.path();
    let oid = head(d);
    stage_commit_link(
        d,
        &commit_link(&oid).replace("example/small", "EXAMPLE/SMALL"),
    );
    let index = d.join(".git/link-index");
    fs::copy(d.join(".git/index"), &index).unwrap();
    stage_commit_link(d, &commit_link("0000000"));
    let out = run(d, &["--staged", "--index-file", index.to_str().unwrap()]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_link_failure(d, &["--staged"], "一意");
}

#[test]
fn commit_links_reject_sha256_repository_only_when_linked() {
    let dir = linked_repo_format("sha256");
    let d = dir.path();
    let oid = head(d);
    assert_eq!(oid.len(), 64);
    let out = run(d, &["--tracked"]);
    assert!(out.status.success(), "{}", stderr(&out));
    stage_commit_link(d, &commit_link(&oid[..7]));
    assert_link_failure(d, &["--tracked"], "SHA-256");
}

#[test]
fn tracked_version_items_use_release_date_instead_of_month() {
    for (date, exit) in [("2026-10-31", 0), ("2026-11-09", 0), ("2026-11-10", 1)] {
        let dir = island_repo(Some("https://github.com/example/island.git"));
        write(
            dir.path(),
            ".config/develop-tools.json",
            r#"{"release":{"changelogStamp":true,"notes":{"mode":"changelog-section","language":"en"}}}"#,
        );
        write(
            dir.path(),
            "CHANGELOG.md",
            &format!(
                "# Changelog\n> Older entries remain in git history.\n\n## 2026-11\n\n### 1.2.3 (2026-11-09)\n\nSummary.\n\n- **October ({date}/v1.2.3)**: Carried over.\n\n### 1.2.2 (2026-11-01)\n\nOlder summary.\n\n- **Previous (2026-11-01/v1.2.2)**: Remains.\n"
            ),
        );
        git(dir.path(), &["add", "."]);
        let out = run(dir.path(), &["--tracked"]);
        assert_eq!(out.status.code(), Some(exit), "{date}: {}", stderr(&out));
        if exit == 1 {
            assert!(
                stderr(&out).contains("版小節の日付より後"),
                "{}",
                stderr(&out)
            );
        }
    }
}

#[test]
fn resident_links_and_approval_procedures_are_not_decision_notes() {
    let dir = island_repo(None);
    write(
        dir.path(),
        "AGENTS.md",
        "# agents\n[手順](docs/reviews/2026-11-13-reference.md)\n承認フロー（読み取り → owner 承認 → 実行）\n",
    );
    write(
        dir.path(),
        "docs/reviews/2026-11-13-reference.md",
        "# reference\n",
    );
    git(dir.path(), &["add", "."]);
    let out = run(dir.path(), &["--staged"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(
        !stderr(&out).contains("[resident-annotation]"),
        "{}",
        stderr(&out)
    );
}

#[test]
fn resident_numeric_ranges_are_not_dates_and_fullwidth_notes_after_links_fail() {
    let dir = island_repo(None);
    write(
        dir.path(),
        "AGENTS.md",
        "# agents\n対象（HTTP 400/500）\n目安（100-200 行）\n接続（port 80/443）\n[^1]（2026-11-09）\n決定（決定11-09）\n",
    );
    git(dir.path(), &["add", "."]);
    let out = run(dir.path(), &["--staged"]);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    let err = stderr(&out);
    let findings: Vec<_> = err
        .lines()
        .filter(|line| line.contains("[resident-annotation]"))
        .collect();
    assert_eq!(findings.len(), 2, "{err}");
    assert!(findings[0].contains("AGENTS.md:5:"), "{err}");
    assert!(findings[1].contains("AGENTS.md:6:"), "{err}");
}

/// 公開 CLI の同じ index が、選択した組と未宣言で異なる規則を適用する。
#[test]
fn docs_profile_selects_public_independent_and_defaults_to_all_rules() {
    let dir = repo(None);
    write(dir.path(), "README.md", "# public\n");
    write(dir.path(), "TODO.md", "# TODO\n\n## Now\n\n- [ ] **x**\n");
    write(
        dir.path(),
        "CHANGELOG.md",
        "# Changelog\n\n## Unreleased\n\n- example\n",
    );
    write(dir.path(), "docs/README.md", "# docs\n");
    git(dir.path(), &["add", "."]);
    let default = run(dir.path(), &["--tracked"]);
    for rule in ["changelog", "todo-layout", "required-file"] {
        assert!(
            stderr(&default).contains(&format!("[{rule}]")),
            "{}",
            stderr(&default)
        );
    }
    write(
        dir.path(),
        ".config/develop-tools.json",
        r#"{"docsProfile":"public-independent"}"#,
    );
    git(dir.path(), &["add", "."]);
    let public = run(dir.path(), &["--tracked"]);
    assert_eq!(public.status.code(), Some(0), "{}", stderr(&public));
    // 未 staged の選択解除は index の選択に影響しない。
    write(dir.path(), ".config/develop-tools.json", "{}");
    let public = run(dir.path(), &["--tracked"]);
    assert_eq!(public.status.code(), Some(0), "{}", stderr(&public));
}

#[test]
fn public_docs_profile_keeps_links_capacity_and_resident_errors() {
    let dir = repo(None);
    write(
        dir.path(),
        ".config/develop-tools.json",
        r#"{"docsProfile":"public-independent"}"#,
    );
    write(dir.path(), "README.md", "# public\n[missing](missing.md)\n");
    write(dir.path(), "docs/README.md", "# docs\n");
    write(dir.path(), "docs/orphan.md", "not an H1\n");
    write(
        dir.path(),
        "AGENTS.md",
        &format!(
            "# agents\n規約（owner 決定 2026-11-13）\n{}",
            "x".repeat(12001)
        ),
    );
    git(dir.path(), &["add", "."]);
    let out = run(dir.path(), &["--tracked"]);
    let err = stderr(&out);
    assert_eq!(out.status.code(), Some(1), "{err}");
    for expected in ["missing.md", "容量上限", "[resident-annotation]"] {
        assert!(err.contains(expected), "{expected}: {err}");
    }
    for excluded in [
        "[required-file]",
        "[h1]",
        "[changelog]",
        "[todo-layout]",
        "[index]",
    ] {
        assert!(!err.contains(excluded), "{excluded}: {err}");
    }
}

#[test]
fn docs_profile_rejects_unknown_empty_and_non_string_declarations_without_changelog() {
    let dir = repo(None);
    for value in [r#""unknown""#, r#""""#, "false", "null", "[]", "{}"] {
        write(
            dir.path(),
            ".config/develop-tools.json",
            &format!(r#"{{"docsProfile":{value}}}"#),
        );
        git(dir.path(), &["add", "."]);
        let out = run(dir.path(), &["--tracked"]);
        assert_eq!(out.status.code(), Some(2), "{value}: {}", stderr(&out));
        assert!(stderr(&out).contains("docsProfile"), "{}", stderr(&out));
    }
}

#[test]
fn staged_record_format_and_size_warn_but_tracked_and_range_fail() {
    let dir = linked_repo();
    let root = dir.path();
    let base = head(root);
    let oversized = "x".repeat(360_001);
    write(
        root,
        "TODO.md",
        &format!("# TODO\n\n## Next\n\n- [x] 完了\n\n{oversized}\n"),
    );
    write(
        root,
        "CHANGELOG.md",
        &format!("# Incorrect\n\n{oversized}\n"),
    );
    git(root, &["add", "TODO.md", "CHANGELOG.md"]);

    let assert_records = |out: &Output, exit, prefix: &str| {
        let err = stderr(out);
        assert_eq!(out.status.code(), Some(exit), "{err}");
        for label in ["[todo]", "[todo-layout]", "[changelog]"] {
            assert!(
                err.lines()
                    .any(|line| line.starts_with(prefix) && line.contains(label)),
                "{label}: {err}"
            );
        }
        for name in ["TODO.md", "CHANGELOG.md"] {
            assert!(
                err.lines().any(|line| line.starts_with(prefix)
                    && line.contains(name)
                    && line.contains("容量上限")),
                "{name}: {err}"
            );
        }
        assert_eq!(err.contains("warning: "), exit == 0, "{err}");
    };
    assert_records(
        &run(root, &["--staged"]),
        0,
        "develop-docs-check: warning: ",
    );
    assert_records(&run(root, &["--tracked"]), 1, "develop-docs-check: ");
    git(root, &["commit", "-qm", "layout under test"]);
    assert_records(
        &run(root, &["--range", &base, &head(root)]),
        1,
        "develop-docs-check: ",
    );
}

#[test]
fn docs_profile_selection_follows_the_range_head_and_staged_index() {
    let dir = repo(None);
    write(dir.path(), "README.md", "# public\n");
    write(dir.path(), "TODO.md", "# TODO\n\n## Now\n\n- [ ] **x**\n");
    write(
        dir.path(),
        ".config/develop-tools.json",
        r#"{"docsProfile":"public-independent"}"#,
    );
    git(dir.path(), &["add", "."]);
    git(dir.path(), &["commit", "-qm", "public"]);
    write(dir.path(), ".config/develop-tools.json", "{}");
    write(dir.path(), "README.md", "# changed\n");
    write(dir.path(), "TODO.md", "# TODO\n\n## Next\n\n- [ ] **y**\n");
    git(dir.path(), &["add", "."]);
    let staged = run(dir.path(), &["--staged"]);
    assert_eq!(staged.status.code(), Some(0), "{}", stderr(&staged));
    assert!(
        stderr(&staged)
            .lines()
            .any(|line| line.starts_with("develop-docs-check: warning: ")
                && line.contains("[todo-layout]"))
    );
    git(dir.path(), &["commit", "-qm", "default"]);
    let oid = |name: &str| {
        let mut command = Command::new("git");
        develop_core::strip_git_env(&mut command);
        let out = command
            .args(["rev-parse", name])
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(out.status.success());
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    let out = run(dir.path(), &["--range", &oid("HEAD"), &oid("HEAD~1")]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
}

#[test]
fn tracked_accepts_public_changelog_and_refuses_reference_definitions() {
    let repo = island_repo(Some("https://github.com/example/island.git"));
    let valid = "# Changelog\n\n## [Unreleased]\n\n## [1.2.3] - 2026-11-09\n\n### Fixed\n\n- Fix [setup](https://example.com/setup).\n";
    write(
        repo.path(),
        ".config/develop-tools.json",
        r#"{"release":{"changelogStamp":true,"changelogFormat":"keep-a-changelog","notes":{"mode":"changelog-additions","language":"en"}}}"#,
    );
    write(repo.path(), "CHANGELOG.md", valid);
    git(repo.path(), &["add", "."]);
    let output = run(repo.path(), &["--tracked"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));

    write(
        repo.path(),
        "CHANGELOG.md",
        &format!("{valid}\n[1.2.3]: https://example.com/releases/tag/v1.2.3\n"),
    );
    git(repo.path(), &["add", "CHANGELOG.md"]);
    let output = run(repo.path(), &["--tracked"]);
    assert_eq!(output.status.code(), Some(1), "{}", stderr(&output));
    let message = stderr(&output);
    assert!(message.contains("reference definition"), "{message}");
}

#[test]
fn tracked_accepts_git_log_release_items_on_the_same_date() {
    let dir = island_repo(None);
    write(
        dir.path(),
        ".config/develop-tools.json",
        r#"{"release":{"changelog":"git-log","changelogStamp":false,"notes":{"mode":"changelog-section","language":"en"}}}"#,
    );
    write(
        dir.path(),
        "CHANGELOG.md",
        "# Changelog\n\n> See git history for older changes.\n\n## 2026-12\n\n### 1.2.4 (2026-12-07)\n\n- **Add output (2026-12-07)**: `0123456789abcdef0123456789abcdef01234567`\n- **Keep order (2026-12-07)**: `89abcdef0123456789abcdef0123456789abcdef`\n",
    );
    git(dir.path(), &["add", "."]);
    let out = run(dir.path(), &["--tracked"]);
    assert!(out.status.success(), "{}", stderr(&out));
}

#[test]
fn tracked_git_log_release_preserves_existing_stamped_history() {
    let dir = island_repo(None);
    write(
        dir.path(),
        ".config/develop-tools.json",
        r#"{"release":{"changelog":"git-log","changelogStamp":false}}"#,
    );
    write(
        dir.path(),
        "CHANGELOG.md",
        "# Changelog\n\n> 古い分は git 履歴に任せる。\n\n## 2026-12\n\n### 1.2.4 (2026-12-07)\n\n- **新しい成果（2026-12-07）**: `0123456789abcdef0123456789abcdef01234567`\n\n### 1.2.3 (2026-12-06)\n\n- **公開済みの成果（2026-12-06/v1.2.3）**: 旧形式の項目。\n",
    );
    git(dir.path(), &["add", "."]);
    let out = run(dir.path(), &["--tracked"]);
    assert!(out.status.success(), "{}", stderr(&out));
}

/// 本文の path: git が ignore する path は見ず、前からの欠落は warning、commit が消した path を
/// 指す参照だけを error にする（--staged と --range）。
#[test]
fn path_references_warn_on_old_gaps_and_fail_on_removed_targets() {
    let dir = island_repo(None);
    let root = dir.path();
    write(root, ".gitignore", "target/\n");
    write(root, "docs/kept.md", "# kept\n");
    write(root, "docs/old.md", "# old\n");
    write(
        root,
        "docs/README.md",
        "# docs\n\n[ADR](adr/README.md) · [kept](kept.md)\n",
    );
    write(
        root,
        "README.md",
        "# 入口\n\n`docs/kept.md` `docs/old.md` `target/debug/tool` `docs/never.md`\n",
    );
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "base"]);
    let base = head(root);

    let tracked = run(root, &["--tracked"]);
    let err = stderr(&tracked);
    assert_eq!(tracked.status.code(), Some(0), "{err}");
    let warnings: Vec<_> = err.lines().filter(|line| line.contains("[path]")).collect();
    assert_eq!(warnings.len(), 1, "{err}");
    assert!(warnings[0].contains("warning: README.md:3:"), "{err}");
    assert!(warnings[0].ends_with("-> docs/never.md"), "{err}");

    git(root, &["rm", "-q", "docs/old.md"]);
    let staged = run(root, &["--staged"]);
    let err = stderr(&staged);
    assert_eq!(staged.status.code(), Some(1), "{err}");
    assert!(
        err.lines()
            .any(|line| !line.contains("warning:") && line.ends_with("-> docs/old.md")),
        "{err}"
    );
    assert!(!err.contains("docs/never.md"), "{err}");

    git(root, &["commit", "-qm", "remove"]);
    let range = run(root, &["--range", &base, &head(root)]);
    assert_eq!(range.status.code(), Some(1), "{}", stderr(&range));
    assert!(
        stderr(&range).contains("-> docs/old.md"),
        "{}",
        stderr(&range)
    );
}

/// git check-ignore が判定できない path（tracked の symlink の先）でも検査全体は止めず、warning に留める。
#[cfg(unix)]
#[test]
fn path_references_beyond_a_symlink_do_not_stop_the_check() {
    let dir = island_repo(None);
    let root = dir.path();
    write(root, "real/kept.md", "# kept\n");
    std::os::unix::fs::symlink("../real", root.join("docs/link")).expect("symlink");
    write(root, "README.md", "# 入口\n\n`docs/link/missing.md`\n");
    git(root, &["add", "."]);
    let out = run(root, &["--tracked"]);
    let err = stderr(&out);
    assert_eq!(out.status.code(), Some(0), "{err}");
    assert!(
        err.contains("warning: README.md:3:") && err.contains("-> docs/link/missing.md"),
        "{err}"
    );
}

/// Python の規則だけの行を取り出す。
fn python_findings(out: &Output) -> Vec<String> {
    stderr(out)
        .lines()
        .filter(|line| line.contains("[python]"))
        .map(str::to_owned)
        .collect()
}

#[test]
fn python_sources_fail_in_every_mode_and_profile() {
    for profile in ["", r#"{"docsProfile":"public-independent"}"#] {
        let dir = island_repo(None);
        let root = dir.path();
        if !profile.is_empty() {
            write(root, ".config/develop-tools.json", profile);
        }
        git(root, &["add", "."]);
        git(root, &["commit", "-qm", "base"]);
        let base = head(root);
        write(root, "tests/fixtures/peer.py", "print(1)\n");
        write(root, "docs/notes.pyx", "not python source\n");
        git(root, &["add", "."]);
        for args in [["--tracked"], ["--staged"]] {
            let out = run(root, &args);
            assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
            let found = python_findings(&out);
            assert_eq!(found.len(), 1, "{found:?}");
            assert!(found[0].contains("tests/fixtures/peer.py"), "{found:?}");
            assert!(found[0].contains("python.allowed"), "{found:?}");
        }
        git(root, &["commit", "-qm", "add"]);
        let out = run(root, &["--range", &base, &head(root)]);
        assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
        assert_eq!(python_findings(&out).len(), 1);
    }
}

#[test]
fn python_exceptions_cover_the_declared_file_or_directory_only() {
    let dir = island_repo(None);
    let root = dir.path();
    write(root, "bench/score.py", "");
    write(root, "bench-extra/score.py", "");
    write(root, "scripts/one.py", "");
    write(root, "scripts/two.py", "");
    write(
        root,
        ".config/develop-tools.json",
        r#"{"python":{"allowed":[
            {"path":"bench","reason":"上流の採点が Python"},
            {"path":"scripts/one.py","reason":"連携先の言語"}
        ]}}"#,
    );
    git(root, &["add", "."]);
    let out = run(root, &["--tracked"]);
    let found = python_findings(&out);
    assert_eq!(found.len(), 2, "{}", stderr(&out));
    assert!(found[0].contains("bench-extra/score.py"), "{found:?}");
    assert!(found[1].contains("scripts/two.py"), "{found:?}");

    // 例外を消しただけの差分でも、残った Python を報告する。
    git(root, &["commit", "-qm", "base"]);
    write(root, ".config/develop-tools.json", "{}");
    git(root, &["add", "."]);
    assert_eq!(python_findings(&run(root, &["--staged"])).len(), 4);
}

#[test]
fn python_exceptions_need_a_repo_path_and_a_reason() {
    for allowed in [
        r#"[{"path":"a.py"}]"#,
        r#"[{"path":"a.py","reason":" "}]"#,
        r#"[{"path":".","reason":"全部"}]"#,
        r#"[{"path":"../a.py","reason":"外"}]"#,
        r#"[{"path":"*.py","reason":"glob"}]"#,
        r#"["a.py"]"#,
        r#"{}"#,
    ] {
        let dir = island_repo(None);
        let root = dir.path();
        write(
            root,
            ".config/develop-tools.json",
            &format!(r#"{{"python":{{"allowed":{allowed}}}}}"#),
        );
        git(root, &["add", "."]);
        let out = run(root, &["--tracked"]);
        assert_eq!(out.status.code(), Some(2), "{allowed}: {}", stderr(&out));
        assert!(stderr(&out).contains("python.allowed"), "{}", stderr(&out));
    }
}

#[test]
fn python_in_an_external_skill_needs_a_valid_provenance_record() {
    let dir = island_repo(None);
    let root = dir.path();
    let record = format!(
        "# Upstream provenance\n\n```json\n{{\"name\":\"vendored\",\"repository\":\"https://github.com/example/skills\",\"path\":\"skills/vendored\",\"commit\":\"{}\"}}\n```\n",
        "a".repeat(40)
    );
    write(root, ".claude/skills/vendored/UPSTREAM.md", &record);
    write(root, ".claude/skills/vendored/scripts/run.py", "");
    write(root, ".claude/skills/own/scripts/run.py", "");
    git(root, &["add", "."]);
    let out = run(root, &["--tracked"]);
    let found = python_findings(&out);
    assert_eq!(found.len(), 1, "{}", stderr(&out));
    assert!(found[0].contains(".claude/skills/own/"), "{found:?}");

    // 記録だけを消す・壊す差分でも、例外を失った Python を報告する。
    git(root, &["commit", "-qm", "base"]);
    let base = head(root);
    for broken in [None, Some("# Upstream provenance\n")] {
        let path = ".claude/skills/vendored/UPSTREAM.md";
        match broken {
            None => git(root, &["rm", "-q", path]),
            Some(text) => {
                write(root, path, text);
                git(root, &["add", path]);
            }
        }
        let found = python_findings(&run(root, &["--staged"]));
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(
            found[0].contains("skills/vendored/scripts/run.py"),
            "{found:?}"
        );
    }
    git(root, &["commit", "-qm", "break"]);
    let found = python_findings(&run(root, &["--range", &base, &head(root)]));
    assert_eq!(found.len(), 1, "{found:?}");
}
