use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Command, Output},
};

fn git(root: &Path, args: &[&str]) {
    let output = develop_tools_core::git(root).args(args).output().unwrap();
    assert!(output.status.success(), "{output:?}");
}

fn write(root: &Path, path: &str, content: &str) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

fn cli(root: &Path, args: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_develop-tools"));
    develop_tools_core::strip_git_env(&mut command);
    command
        .current_dir(root)
        .arg("file-name")
        .args(args)
        .output()
        .unwrap()
}

fn commit_fixture(root: &Path) {
    git(
        root,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.test",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.hooksPath=/dev/null",
            "commit",
            "-qm",
            "fixture",
        ],
    );
}

#[test]
fn manifest_placement_is_checked_in_the_selected_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    git(root, &["init", "-q"]);
    write(root, ".config/develop-tools.json", "{}");
    git(root, &["add", "."]);
    commit_fixture(root);
    write(root, ".develop-tools.json", "{}");
    // An untracked legacy file does not change the index's configuration.
    assert!(cli(root, &["check", "--tracked"]).status.success());
    git(root, &["add", "."]);
    commit_fixture(root);
    for args in [
        vec!["check", "--staged"],
        vec!["check", "--tracked"],
        vec!["check", "--range", "HEAD^", "HEAD"],
    ] {
        let out = cli(root, &args);
        assert!(!out.status.success(), "{args:?}: {out:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("manifest_duplicated"),
            "{out:?}"
        );
    }
    git(root, &["rm", ".config/develop-tools.json"]);
    for mode in ["--staged", "--tracked"] {
        let out = cli(root, &["check", mode]);
        assert!(!out.status.success(), "{out:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("manifest_legacy"),
            "{out:?}"
        );
    }
}

#[test]
fn range_checks_only_changed_names_with_configuration_from_head() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    git(root, &["init", "-q"]);
    write(root, "Old_Name.md", "unchanged legacy name");
    write(root, "Deleted_Name.md", "deleted legacy name");
    write(root, "good-name.md", "rename me");
    git(root, &["add", "."]);
    commit_fixture(root);

    git(root, &["rm", "Deleted_Name.md"]);
    git(root, &["mv", "good-name.md", "New_Name.md"]);
    let manifest = ".config/develop-tools.json";
    write(
        root,
        manifest,
        r#"{"fileNames":{"versionedMarkdownDirectories":["docs/releases"]}}"#,
    );
    write(root, "docs/releases/1.2.3.md", "approved versioned name");
    git(root, &["add", "."]);
    commit_fixture(root);

    write(root, manifest, r#"{"fileNames":{"enabledRules":[]}}"#);
    git(root, &["add", manifest]);
    let output = cli(root, &["check", "--range", "HEAD^", "HEAD", "--json"]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        result["violations"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| entry["path"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["New_Name.md"]
    );
}

#[test]
fn new_names_only_checks_additions_rename_and_copy_destinations_in_both_modes() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    git(root, &["init", "-q"]);
    write(root, "Frozen_Name.md", "old content");
    write(root, "rename-source.md", "unique source");
    write(root, "copy-source.md", "unique copy");
    git(root, &["add", "."]);
    commit_fixture(root);

    let findings = |mode: &[&str], new_names_only| {
        let mut args = vec!["check"];
        args.extend_from_slice(mode);
        if new_names_only {
            args.push("--new-names-only");
        }
        args.push("--json");
        let output = cli(root, &args);
        let result: serde_json::Value = serde_json::from_slice(&output.stdout)
            .unwrap_or_else(|_| panic!("{args:?}: {output:?}"));
        let paths: Vec<_> = result["violations"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| entry["path"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(output.status.code(), Some(i32::from(!paths.is_empty())));
        paths
    };
    write(root, "Frozen_Name.md", "updated content");
    git(root, &["add", "Frozen_Name.md"]);
    assert_eq!(findings(&["--staged"], false), ["Frozen_Name.md"]);
    assert!(findings(&["--staged"], true).is_empty());
    commit_fixture(root);
    assert_eq!(
        findings(&["--range", "HEAD^", "HEAD"], false),
        ["Frozen_Name.md"]
    );
    assert!(findings(&["--range", "HEAD^", "HEAD"], true).is_empty());

    write(root, "Frozen_Name.md", "second update");
    write(root, "Added_Name.md", "new content");
    write(root, "Copied_Name.md", "unique copy");
    git(root, &["mv", "rename-source.md", "Renamed_Name.md"]);
    git(root, &["add", "."]);
    let expected = ["Added_Name.md", "Copied_Name.md", "Renamed_Name.md"];
    assert_eq!(findings(&["--staged"], true), expected);
    commit_fixture(root);
    assert_eq!(findings(&["--range", "HEAD^", "HEAD"], true), expected);
}

#[test]
fn new_names_only_checks_parents_created_or_renamed_since_the_base() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    git(root, &["init", "-q"]);
    write(root, "crate/Cargo.toml", "[package]\nname = \"crate\"\n");
    write(root, "crate/src/train-job/existing.rs", "// legacy module");
    write(root, "crate/src/old_module/service.rs", "// rename source");
    git(root, &["add", "."]);
    commit_fixture(root);

    let check = |mode: &[&str], expected: &[&str]| {
        let mut args = vec!["check"];
        args.extend_from_slice(mode);
        args.extend(["--new-names-only", "--json"]);
        let output = cli(root, &args);
        assert_eq!(
            output.status.code(),
            Some(i32::from(!expected.is_empty())),
            "{args:?}: {output:?}"
        );
        let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let paths = result["violations"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| entry["path"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(paths, expected, "{args:?}");
    };

    write(root, "crate/src/train-job/new_file.rs", "// valid name");
    git(root, &["add", "."]);
    check(&["--staged"], &[]);
    commit_fixture(root);
    check(&["--range", "HEAD^", "HEAD"], &[]);

    write(
        root,
        "crate/src/train-job/new-child/service.rs",
        "// new module",
    );
    git(
        root,
        &["mv", "crate/src/old_module", "crate/src/renamed-module"],
    );
    git(root, &["add", "."]);
    let expected = ["crate/src/renamed-module", "crate/src/train-job/new-child"];
    check(&["--staged"], &expected);
    commit_fixture(root);
    check(&["--range", "HEAD^", "HEAD"], &expected);
    check(
        &[
            "--range",
            "0000000000000000000000000000000000000000",
            "HEAD",
        ],
        &[
            "crate/src/renamed-module",
            "crate/src/train-job",
            "crate/src/train-job/new-child",
        ],
    );
}

#[test]
fn range_fails_for_an_unavailable_base_and_supports_a_new_ref() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    git(root, &["init", "-q"]);
    write(root, "Old_Name.md", "fixture");
    git(root, &["add", "."]);
    commit_fixture(root);
    let missing = cli(root, &["check", "--range", "no-such-ref", "HEAD"]);
    assert_eq!(missing.status.code(), Some(2), "{missing:?}");
    assert!(String::from_utf8_lossy(&missing.stderr).contains("no-such-ref"));
    let initial = cli(
        root,
        &[
            "check",
            "--range",
            "0000000000000000000000000000000000000000",
            "HEAD",
        ],
    );
    assert_eq!(initial.status.code(), Some(1), "{initial:?}");
    assert!(String::from_utf8_lossy(&initial.stdout).contains("Old_Name.md"));
}

#[test]
fn check_help_explains_when_file_names_configuration_takes_effect() {
    let dir = tempfile::tempdir().unwrap();
    let output = cli(dir.path(), &["check", "--help"]);

    assert!(output.status.success(), "{output:?}");
    let help = String::from_utf8(output.stdout).unwrap();
    assert!(help.contains("Git index から設定を読みます"));
    assert!(help.contains("fileNames を変えたら、.config/develop-tools.json を stage"));
}

#[test]
fn versioned_markdown_requires_a_declared_direct_parent_in_the_index() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    git(root, &["init", "-q"]);
    let manifest = ".config/develop-tools.json";
    let allowed = "docs/releases/12.3.004.md";
    let violations = [
        "docs/releases/1.2.md",
        "docs/releases/1.2.3.4.md",
        "docs/releases/1..3.md",
        "docs/releases/v1.2.3.md",
        "docs/releases/1.2.3-rc.md",
        "docs/releases/１.2.3.md",
        "docs/releases/1.2.3.MD",
        "docs/releases/1.2.3.json",
        "docs/releases/Bad_Name.md",
        "docs/releases/archive/1.2.3.md",
        "docs/releases-extra/1.2.3.md",
    ];
    write(root, manifest, "{}");
    for path in [allowed, "docs/releases/release-notes.md"]
        .into_iter()
        .chain(violations)
    {
        write(root, path, "fixture");
    }
    git(root, &["add", "."]);
    write(
        root,
        manifest,
        r#"{"fileNames":{"versionedMarkdownDirectories":["docs/releases"]}}"#,
    );
    for (stage_declaration, expected_allowed) in [(false, false), (true, true)] {
        if stage_declaration {
            git(root, &["add", "--", manifest]);
        }
        for mode in ["--staged", "--tracked"] {
            let output = cli(root, &["check", mode, "--json"]);
            assert_eq!(output.status.code(), Some(1), "{mode}: {output:?}");
            let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
            let actual: std::collections::BTreeSet<_> = result["violations"]
                .as_array()
                .unwrap()
                .iter()
                .map(|entry| entry["path"].as_str().unwrap())
                .collect();
            let expected: std::collections::BTreeSet<_> = violations
                .into_iter()
                .chain((!expected_allowed).then_some(allowed))
                .collect();
            assert_eq!(actual, expected, "{mode}");
        }
    }
}

#[test]
fn versioned_markdown_rejects_invalid_directory_declarations() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    git(root, &["init", "-q"]);
    write(root, "docs/file.md", "fixture");
    git(root, &["add", "."]);
    git(
        root,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.test",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.hooksPath=/dev/null",
            "commit",
            "-qm",
            "fixture",
        ],
    );
    let manifest = ".config/develop-tools.json";
    for directories in [
        serde_json::json!("docs/releases"),
        serde_json::json!([false]),
        serde_json::json!([""]),
        serde_json::json!(["."]),
        serde_json::json!(["../releases"]),
        serde_json::json!(["/docs/releases"]),
        serde_json::json!(["docs/releases/"]),
        serde_json::json!(["docs/*"]),
        serde_json::json!(["docs/file.md"]),
    ] {
        let declaration = serde_json::json!({
            "fileNames": {"versionedMarkdownDirectories": directories}
        });
        write(root, manifest, &declaration.to_string());
        git(root, &["add", "--", manifest]);
        for mode in ["--staged", "--tracked"] {
            let output = cli(root, &["check", mode]);
            assert_eq!(
                output.status.code(),
                Some(2),
                "{mode}: {directories}: {output:?}"
            );
            assert!(
                String::from_utf8_lossy(&output.stderr).contains("versionedMarkdownDirectories"),
                "{output:?}"
            );
        }
    }
}

#[test]
fn path_only_commit_checks_the_temporary_index_from_git() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source");
    let root = dir.path().join("linked");
    fs::create_dir(&source).unwrap();
    git(&source, &["init", "-q"]);
    let commit_config = [
        "-c",
        "user.name=Fixture",
        "-c",
        "user.email=fixture@example.test",
        "-c",
        "commit.gpgsign=false",
    ];
    git(
        &source,
        &[
            commit_config.as_slice(),
            &[
                "-c",
                "core.hooksPath=/dev/null",
                "commit",
                "--allow-empty",
                "-qm",
                "fixture",
            ],
        ]
        .concat(),
    );
    git(
        &source,
        &["worktree", "add", "-q", "--detach", root.to_str().unwrap()],
    );

    let violation = "Bad_Name.md";
    write(&root, violation, "fixture");
    git(&root, &["add", "-N", "--", violation]);
    assert_eq!(cli(&root, &["check", "--staged"]).status.code(), Some(0));

    // Record the actual CLI exit and stop the fixture commit even on regression.
    let hook = dir.path().join("hooks/pre-commit");
    write(
        dir.path(),
        "hooks/pre-commit",
        r#"#!/bin/sh
test -n "$GIT_INDEX_FILE" || exit 96
"$NAMING_CLI" file-name check --staged --json > "$NAMING_OUT"
check_exit=$?
printf '%s\n' "$check_exit" > "$NAMING_EXIT"
test "$check_exit" != 0 || exit 97
exit "$check_exit"
"#,
    );
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    let check_output = dir.path().join("naming.json");
    let check_exit = dir.path().join("naming.exit");
    let attempt = develop_tools_core::git(&root)
        .args(commit_config)
        .arg("-c")
        .arg(format!(
            "core.hooksPath={}",
            hook.parent().unwrap().display()
        ))
        .args(["commit", "-m", "path-only", "--only", "--", violation])
        .env("NAMING_CLI", env!("CARGO_BIN_EXE_develop-tools"))
        .env("NAMING_OUT", &check_output)
        .env("NAMING_EXIT", &check_exit)
        .output()
        .unwrap();
    assert_eq!(attempt.status.code(), Some(1), "{attempt:?}");
    assert_eq!(fs::read_to_string(check_exit).unwrap(), "1\n");
    let path_only: serde_json::Value =
        serde_json::from_slice(&fs::read(check_output).unwrap()).unwrap();
    assert_eq!(
        path_only["violations"],
        serde_json::json!([{ "path": violation, "rule": "markdown" }])
    );

    git(&root, &["add", "--", violation]);
    for mode in ["--staged", "--tracked"] {
        let output = cli(&root, &["check", mode, "--json"]);
        assert_eq!(output.status.code(), Some(1), "{mode}: {output:?}");
        let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(result["violations"], path_only["violations"]);
    }
}

#[test]
fn rejects_an_inherited_index_from_another_repository() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    let other = dir.path().join("other");
    for repo in [&root, &other] {
        fs::create_dir(repo).unwrap();
        git(repo, &["init", "-q"]);
        write(repo, "good-name.md", "fixture");
        git(repo, &["add", "--", "good-name.md"]);
    }

    let mut command = Command::new(env!("CARGO_BIN_EXE_develop-tools"));
    develop_tools_core::strip_git_env(&mut command);
    let output = command
        .current_dir(&root)
        .env("GIT_INDEX_FILE", other.join(".git/index"))
        .args(["file-name", "check", "--staged"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stderr).contains("GIT_INDEX_FILE"));
}

#[test]
fn checks_index_names_and_keeps_report_mode_non_blocking() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    git(root, &["init", "-q"]);
    write(root, "src/odd-dir/_bad.rs", "");
    write(root, "docs/bad.name.json", "{}");
    write(root, "config/data.schema.json", "{}");
    write(root, "src/_helper.server.test.ts", "");
    write(root, "docs/adr/0001-a-decision.md", "");
    write(root, "README.ja.md", "");
    write(root, "bootstrap.d/01-setup.sh", "");
    write(root, "assets/bad_name.yaml", "");
    git(root, &["add", "."]);
    git(
        root,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.test",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-qm",
            "fixture",
        ],
    );

    let tracked = cli(root, &["check", "--tracked", "--report", "--json"]);
    assert_eq!(tracked.status.code(), Some(0), "{tracked:?}");
    let findings: serde_json::Value = serde_json::from_slice(&tracked.stdout).unwrap();
    assert_eq!(findings["count"], 3);
    for path in ["src/odd-dir/_bad.rs", "src/odd-dir", "docs/bad.name.json"] {
        assert!(
            findings["violations"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["path"] == path)
        );
    }
    assert_eq!(cli(root, &["check", "--tracked"]).status.code(), Some(1));
    git(root, &["mv", "docs/bad.name.json", "docs/good-name.json"]);
    write(root, "untracked-bad_name.json", "{}");
    assert_eq!(cli(root, &["check", "--staged"]).status.code(), Some(0));
}

#[test]
fn accepts_archify_roles_and_rejects_unlisted_or_multiple_json_roles() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    git(root, &["init", "-q"]);

    for path in [
        "docs/architecture/public-api.architecture.json",
        ".claude/skills/archify/examples/agent-tool-call.workflow.json",
        ".claude/skills/archify/examples/async-job-roundtrip.sequence.json",
        ".claude/skills/archify/examples/event-stream.dataflow.json",
        ".claude/skills/archify/examples/agent-run.lifecycle.json",
        "docs/arbitrary.backup.json",
        "docs/stacked.architecture.config.json",
    ] {
        write(root, path, "{}");
    }
    git(root, &["add", "."]);

    let output = cli(root, &["check", "--staged", "--report", "--json"]);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let findings: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        findings["violations"],
        serde_json::json!([
            {"path": "docs/arbitrary.backup.json", "rule": "json"},
            {"path": "docs/stacked.architecture.config.json", "rule": "json"}
        ])
    );
}

#[test]
fn docs_check_rejects_a_hand_edited_rule_table() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let rendered = cli(root, &["docs", "--render"]);
    assert_eq!(rendered.status.code(), Some(0), "{rendered:?}");
    let block = String::from_utf8(rendered.stdout).unwrap();
    assert!(block.contains("全拡張子の共通除外"));
    assert!(block.contains("`fileNames.excludedDirectories`"));
    assert!(block.contains("CLAUDE・GEMINI・DESIGN"));
    assert!(block.contains("NOTICE・THIRD_PARTY_NOTICES"));
    write(root, "rules.md", &format!("# Rules\n\n{block}\n"));
    assert_eq!(
        cli(root, &["docs", "--check", "rules.md"]).status.code(),
        Some(0)
    );
    let changed = block.replacen("snake_case", "kebab-case", 1);
    assert_ne!(changed, block);
    write(root, "rules.md", &format!("# Rules\n\n{changed}\n"));
    assert_eq!(
        cli(root, &["docs", "--check", "rules.md"]).status.code(),
        Some(1)
    );
}

#[test]
fn generated_rust_directory_exclusion_uses_the_index_and_a_path_boundary() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    git(root, &["init", "-q"]);
    write(root, "Cargo.toml", "[workspace]\n");
    write(
        root,
        "nested/ok-package/Cargo.toml",
        "[package]\nname = 'sample'\n",
    );
    write(root, "nested/ok-package/src/bin/hello-world.rs", "");
    write(root, "src/generated/schema.v1.rs", "");
    write(root, "src/generated-extra/one-two.rs", "");
    write(
        root,
        ".config/develop-tools.json",
        r#"{"fileNames":{"excludedDirectories":["src/generated"]}}"#,
    );
    git(root, &["add", "."]);
    // Unstaged settings do not affect the staged check.
    write(root, ".config/develop-tools.json", "{}");
    let output = cli(root, &["check", "--staged", "--report", "--json"]);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let findings: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(findings["count"], 3);
    for path in [
        "nested/ok-package/src/bin/hello-world.rs",
        "src/generated-extra",
        "src/generated-extra/one-two.rs",
    ] {
        assert!(
            findings["violations"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["path"] == path)
        );
    }
    write(
        root,
        ".config/develop-tools.json",
        r#"{"fileNames":{"excludedDirectories":["../outside"]}}"#,
    );
    git(root, &["add", ".config/develop-tools.json"]);
    assert_eq!(
        cli(root, &["check", "--staged", "--report"]).status.code(),
        Some(2)
    );
}

#[test]
fn checks_only_enabled_rules_and_excludes_directories_for_every_extension() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    git(root, &["init", "-q"]);
    for path in [
        "Bad.ts",
        "bad_name.sh",
        "2026-12-09-record.md",
        "AGENTS.md",
        "GEMINI.md",
        "DESIGN.md",
        "THIRD_PARTY_NOTICES.md",
        "README.ja-JP.md",
        ".github/PULL_REQUEST_TEMPLATE.md",
        "PULL_REQUEST_TEMPLATE.md",
        "bad name.md",
        "名前.md",
        "bootstrap.d/22-1password-agent.sh",
        "scripts/22-1password-agent.sh",
        ".custom-tool.json",
        ".bad_name.jsonc",
        "vendor/bad_name.json",
        "vendor/Bad 文書.md",
        "vendor-more/bad_name.json",
        "bad_package/Cargo.toml",
        "workspace_only/Cargo.toml",
    ] {
        let content = match path {
            "bad_package/Cargo.toml" => "[package]\nname = 'sample'\n",
            "workspace_only/Cargo.toml" => "[workspace]\n",
            _ => "",
        };
        write(root, path, content);
    }
    write(
        root,
        ".config/develop-tools.json",
        r#"{"fileNames":{"excludedDirectories":["vendor"]}}"#,
    );
    git(root, &["add", "."]);
    let output = cli(root, &["check", "--tracked", "--report", "--json"]);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let findings: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let actual: Vec<_> = findings["violations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["path"].as_str().unwrap())
        .collect();
    assert_eq!(
        actual,
        [
            ".bad_name.jsonc",
            "Bad.ts",
            "PULL_REQUEST_TEMPLATE.md",
            "bad name.md",
            "bad_name.sh",
            "bad_package",
            "scripts/22-1password-agent.sh",
            "vendor-more/bad_name.json",
            "名前.md",
        ]
    );
    write(
        root,
        ".config/develop-tools.json",
        r#"{"fileNames":{"enabledRules":["typescript"]}}"#,
    );
    git(root, &["add", ".config/develop-tools.json"]);
    let output = cli(root, &["check", "--staged", "--report", "--json"]);
    let findings: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(findings["count"], 1);
    assert_eq!(findings["violations"][0]["path"], "Bad.ts");
    assert_eq!(cli(root, &["check", "--help"]).status.code(), Some(0));
}

#[test]
fn an_invalid_utf8_git_name_is_reported_without_stopping_the_scan() {
    use std::io::Write;
    use std::process::Stdio;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    git(root, &["init", "-q"]);
    write(root, "good.rs", "");
    git(root, &["add", "."]);
    let hash = develop_tools_core::git(root)
        .args(["rev-parse", ":good.rs"])
        .output()
        .unwrap();
    assert!(hash.status.success());
    let mut input =
        format!("100644 {}\t", String::from_utf8_lossy(&hash.stdout).trim()).into_bytes();
    input.extend_from_slice(b"bad-\xff.rs\0");
    let mut child = develop_tools_core::git(root)
        .args(["update-index", "-z", "--index-info"])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(&input).unwrap();
    assert!(child.wait().unwrap().success());
    let output = cli(root, &["check", "--tracked", "--report", "--json"]);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let findings: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(findings["count"], 1);
    assert_eq!(findings["violations"][0]["path"], r"bad-\xff.rs");
    assert_eq!(cli(root, &["check", "--tracked"]).status.code(), Some(1));
}

#[test]
fn excludes_migration_metadata_and_imported_skill_directories_only() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    git(root, &["init", "-q"]);
    for path in [
        "src/db/migrations/meta/0000_snapshot.json",
        "src/db/migrations/meta-other/0000_snapshot.json",
        ".claude/skills/archify/examples/agent-run.lifecycle.json",
        ".claude/skills/archify/Bad Document.md",
        ".claude/skills/archify-local/Bad Document.md",
    ] {
        write(root, path, "");
    }
    write(
        root,
        ".config/develop-tools.json",
        r#"{"fileNames":{"excludedDirectories":["src/db/migrations/meta",".claude/skills/archify"]}}"#,
    );
    git(root, &["add", "."]);
    for mode in ["--staged", "--tracked"] {
        let output = cli(root, &["check", mode, "--report", "--json"]);
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        let findings: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let paths: Vec<_> = findings["violations"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["path"].as_str().unwrap())
            .collect();
        assert_eq!(
            paths,
            [
                ".claude/skills/archify-local/Bad Document.md",
                "src/db/migrations/meta-other/0000_snapshot.json"
            ]
        );
    }

    write(
        root,
        ".config/develop-tools.json",
        r#"{"fileNames":{"excludedDirectories":["src/db/migrations/meta/0000_snapshot.json"]}}"#,
    );
    git(root, &["add", ".config/develop-tools.json"]);
    for mode in ["--staged", "--tracked"] {
        assert_eq!(
            cli(root, &["check", mode, "--report"]).status.code(),
            Some(2)
        );
    }
}

#[test]
fn reports_excluded_file_counts_without_hiding_a_parent_rust_module() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    git(root, &["init", "-q"]);
    write(
        root,
        "bad-package/Cargo.toml",
        "[package]\nname = 'fixture'\n",
    );
    write(root, "bad-package/src/bad-module/generated/Bad-File.rs", "");
    write(
        root,
        "bad-package/src/bad-module/generated/Some Name.json",
        "",
    );
    write(
        root,
        "bad-package/src/bad-module/generated/nested/bad-name.rs",
        "",
    );
    write(
        root,
        ".config/develop-tools.json",
        r#"{"fileNames":{"excludedDirectories":["bad-package/src/bad-module/generated","bad-package/src/bad-module/generated/nested","vendor"]}}"#,
    );
    git(root, &["add", "."]);

    for mode in ["--staged", "--tracked"] {
        let output = cli(root, &["check", mode, "--report", "--json"]);
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        let findings: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(
            findings["violations"],
            serde_json::json!([{"path": "bad-package/src/bad-module", "rule": "rust-module-directory"}]),
        );
        assert_eq!(
            findings["excludedDirectories"],
            serde_json::json!({
                "bad-package/src/bad-module/generated": 3,
                "bad-package/src/bad-module/generated/nested": 1,
                "vendor": 0
            }),
        );
    }
}

#[test]
fn vendored_skill_exclusion_uses_provenance_and_distribution_from_the_index() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    git(root, &["init", "-q"]);
    let provenance = |name: &str, repository: &str| {
        let mut record = serde_json::json!({
            "name": name,
            "repository": repository,
            "path": format!("skills/{name}"),
            "commit": "0123456789abcdef0123456789abcdef01234567",
        });
        if name == "vendored" {
            record["verifiedUpstreamCommit"] = record["commit"].clone();
            record["commit"] = "未確認".into();
            record["importedCommit"] = "abcdef0123456789abcdef0123456789abcdef01".into();
        }
        format!("# Upstream provenance\n\n```json\n{record}\n```\n")
    };
    for name in ["vendored", "vendored-local", "broken", "untracked-origin"] {
        write(root, &format!(".claude/skills/{name}/SKILL.md"), "");
        write(root, &format!(".claude/skills/{name}/BAD_NAME.md"), "");
    }
    for name in ["vendored", "vendored-local", "broken"] {
        let source = if name == "broken" {
            ""
        } else {
            "https://github.com/example/skills"
        };
        write(
            root,
            &format!(".claude/skills/{name}/UPSTREAM.md"),
            &provenance(name, source),
        );
    }
    write(
        root,
        ".claude/skills/.distributed",
        "vendored\nbroken\nuntracked-origin\n",
    );
    git(root, &["add", "."]);
    write(root, ".claude/skills/vendored/UPSTREAM.md", "dirty");
    write(
        root,
        ".claude/skills/untracked-origin/UPSTREAM.md",
        &provenance("untracked-origin", "https://github.com/example/skills"),
    );
    for mode in ["--staged", "--tracked"] {
        let output = cli(root, &["check", mode, "--report", "--json"]);
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        let findings: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let bad_names: Vec<_> = findings["violations"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|item| item["path"].as_str())
            .filter(|path| path.ends_with("/BAD_NAME.md"))
            .collect();
        assert_eq!(
            bad_names,
            [
                ".claude/skills/broken/BAD_NAME.md",
                ".claude/skills/untracked-origin/BAD_NAME.md",
                ".claude/skills/vendored-local/BAD_NAME.md"
            ]
        );
        assert_eq!(
            findings["excludedDirectories"],
            serde_json::json!({".claude/skills/vendored": 3})
        );
    }

    git(root, &["rm", "--cached", ".claude/skills/.distributed"]);
    let local = cli(root, &["check", "--tracked", "--report", "--json"]);
    let local: serde_json::Value = serde_json::from_slice(&local.stdout).unwrap();
    assert_eq!(local["excludedDirectories"], serde_json::json!({}));

    write(
        root,
        ".claude/sync-targets.json",
        r#"{"metaRoot":"meta-root","targets":[],"repositoryPolicies":{"meta-root":{"canonicalRoot":"meta-root"}}}"#,
    );
    git(root, &["add", ".claude/sync-targets.json"]);
    let source = cli(root, &["check", "--tracked", "--report", "--json"]);
    let source: serde_json::Value = serde_json::from_slice(&source.stdout).unwrap();
    let excluded: Vec<_> = source["excludedDirectories"]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        excluded,
        [".claude/skills/vendored", ".claude/skills/vendored-local"]
    );
}
