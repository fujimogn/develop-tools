use develop_tools_core::rust_ci::NEXTEST_INSTALL;
use std::{fs, path::Path, process::Command};

const PUBLISHED: &str = include_str!("golden/published-record-only-skip.yml");
const SAMPLE_REPO: &str = include_str!("golden/published-sample-repo-rust.yml");
const TOOLS_WORKSPACE: &[(&str, &str)] = &[
    (
        "tools/Cargo.toml",
        "[workspace]\nmembers = []\nresolver = \"3\"\n",
    ),
    ("tools/Cargo.lock", "version = 4\n"),
    (
        "tools/rust-toolchain.toml",
        "[toolchain]\nchannel = \"1.100.1\"\n",
    ),
];
const TOOLS_COVERAGE: &[&str] = &[
    "rust:1",
    "rust:3",
    "rust:4",
    "rust:5",
    "cargo:tools/Cargo.toml",
    "cargo:tools/Cargo.lock",
    "config:tools/rust-toolchain.toml",
];

fn git(root: &Path, args: &[&str]) {
    let output = develop_tools_core::git(root).args(args).output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn check_workflow(workflow: &str) -> std::process::Output {
    check_fixture(
        workflow,
        serde_json::json!({"ci":{"recordOnlySkip":true,"rust":{"workspaces":["."],"extraSteps":[
            "cargo xtask records:check-root", "cargo xtask forbidden-content --pattern '#: x'"
        ]}}}),
        &[
            ("Cargo.toml", "[workspace]\nmembers = []\n"),
            ("Cargo.lock", "version = 4\n"),
        ],
        &[],
    )
}

fn check_fixture(
    workflow: &str,
    declaration: serde_json::Value,
    files: &[(&str, &str)],
    coverage: &[&str],
) -> std::process::Output {
    let repo = tempfile::Builder::new()
        .prefix("develop-meta-ci-scope-")
        .tempdir()
        .unwrap();
    let root = repo.path();
    fs::create_dir_all(root.join(".github/workflows")).unwrap();
    fs::create_dir_all(root.join(".config")).unwrap();
    fs::write(root.join(".github/workflows/ci-develop.yml"), workflow).unwrap();
    fs::write(
        root.join(".config/develop-tools.json"),
        declaration.to_string(),
    )
    .unwrap();
    fs::write(
        root.join("coverage.json"),
        serde_json::to_vec(coverage).unwrap(),
    )
    .unwrap();
    for (path, bytes) in files {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }
    git(root, &["init", "-q"]);
    git(root, &["add", "-A"]);

    Command::new(env!("CARGO_BIN_EXE_ci-change-scope"))
        .current_dir(root)
        .args(["--check-dependencies", "coverage.json"])
        .output()
        .unwrap()
}

#[test]
fn published_workflow_rejects_unproven_declared_extra_steps() {
    let output = check_workflow(PUBLISHED);
    assert_eq!(output.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .contains("unknown command: cargo xtask records:check-root"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn generated_rust_checkout_rejects_changed_inputs_and_action() {
    let (before_rust, rust_job) = PUBLISHED.split_once("  rust:\n").unwrap();
    let checkout = "      - uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1\n        with:\n          persist-credentials: false";
    assert!(rust_job.contains(checkout));
    for changed in [
        "      - uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1\n        with:\n          fetch-depth: 0\n          persist-credentials: false",
        "      - uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1\n        with:\n          persist-credentials: false\n        run: echo bypass",
        "      - uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1\n        with:\n          persist-credentials: true",
        "      - uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1\n        with:\n          persist_credentials: false",
        "      - uses: actions/checkout@aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa # v7.0.1\n        with:\n          persist-credentials: false",
        "      - uses: oven-sh/setup-bun@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1\n        with:\n          persist-credentials: false",
        "      - uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1",
    ] {
        let workflow = format!(
            "{before_rust}  rust:\n{}",
            rust_job.replacen(checkout, changed, 1)
        );
        let output = check_workflow(&workflow);
        assert_eq!(output.status.code(), Some(1), "{changed}");
        assert!(
            String::from_utf8_lossy(&output.stderr)
                .contains(".github/workflows/ci-develop.yml:rust:0"),
            "{changed}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[test]
fn generated_rust_cache_rejects_steps_that_differ_from_the_declaration() {
    let (before_rust, rust_job) = PUBLISHED.split_once("  rust:\n").unwrap();
    for (original, replacement) in [
        ("            .\n", "            tools\n"),
        (
            "          shared-key: ci-develop\n",
            "          shared-key: different\n",
        ),
        (
            "          save-if: ${{ github.event_name == 'push' }}\n",
            "          save-if: false\n",
        ),
        (
            "          shared-key: ci-develop\n",
            "          shared-key: ci-develop\n          cache-on-failure: true\n",
        ),
        (
            "        continue-on-error: true\n",
            "        continue-on-error: false\n",
        ),
        (
            "        continue-on-error: true\n",
            "        continue-on-error: true\n        name: Other step\n",
        ),
        ("Swatinem/rust-cache@", "other/cache@"),
        (
            "d1527c8f67ef9af357290475d4af4b0fab8f12e0",
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        ),
        (
            "        continue-on-error: true\n        with:\n          workspaces: |\n            .\n          shared-key: ci-develop\n          save-if: ${{ github.event_name == 'push' }}\n",
            "",
        ),
    ] {
        assert!(rust_job.contains(original), "{original}");
        let workflow = format!(
            "{before_rust}  rust:\n{}",
            rust_job.replacen(original, replacement, 1)
        );
        let output = check_workflow(&workflow);
        assert_eq!(output.status.code(), Some(1), "{replacement}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("unresolved step setting: .github/workflows/ci-develop.yml:rust:2"),
            "{replacement}: {stderr}"
        );
    }
}

#[test]
fn published_sample_repo_rust_fixture_passes_the_dependency_check() {
    let output = check_fixture(
        SAMPLE_REPO,
        serde_json::json!({"ci":{"recordOnlySkip":true,"rust":{"workspaces":["tools"]}}}),
        TOOLS_WORKSPACE,
        TOOLS_COVERAGE,
    );
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn generated_cargo_steps_reject_changes_and_require_dependency_coverage() {
    let declaration =
        serde_json::json!({"ci":{"recordOnlySkip":true,"rust":{"workspaces":["tools"]}}});
    for (workflow, coverage, reason) in [
        (
            SAMPLE_REPO.replace("cargo fmt --all --check", "cargo fmt --all"),
            TOOLS_COVERAGE,
            "ci-develop.yml:rust:3",
        ),
        (
            SAMPLE_REPO.replace(
                "cargo clippy --workspace --all-targets --locked -- -D warnings",
                "cargo clippy",
            ),
            TOOLS_COVERAGE,
            "ci-develop.yml:rust:4",
        ),
        (
            SAMPLE_REPO.replace(
                "cargo test --workspace --locked --lib --bins",
                "cargo test --workspace --locked",
            ),
            TOOLS_COVERAGE,
            "ci-develop.yml:rust:5",
        ),
        (
            SAMPLE_REPO.to_owned(),
            &TOOLS_COVERAGE[..TOOLS_COVERAGE.len() - 1],
            "adapter coverage mismatch",
        ),
    ] {
        let output = check_fixture(&workflow, declaration.clone(), TOOLS_WORKSPACE, coverage);
        assert_eq!(output.status.code(), Some(1));
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains(reason), "{stderr}");
    }
}

#[test]
fn exact_declared_build_step_is_covered() {
    let build = "cargo build --locked --manifest-path tools/Cargo.toml --bins";
    let workflow = SAMPLE_REPO.replace(
        "# <!-- END develop-tools:ci-develop:standard -->",
        &format!("      - run: '{build}'\n# <!-- END develop-tools:ci-develop:standard -->"),
    );
    let declaration = serde_json::json!({"ci":{"recordOnlySkip":true,"rust":{
        "workspaces":["tools"],"extraSteps":[build]
    }}});
    let mut coverage = TOOLS_COVERAGE.to_vec();
    coverage.push("rust:6");
    let output = check_fixture(&workflow, declaration, TOOLS_WORKSPACE, &coverage);
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn generated_nextest_requires_exact_setup_and_covers_its_config() {
    let workflow = SAMPLE_REPO
        .replace(
            "      - run: rustup show",
            &format!("      - uses: {NEXTEST_INSTALL}\n        with:\n          tool: cargo-nextest@0.9.152\n          checksum: true\n          fallback: none\n      - run: rustup show"),
        )
        .replace(
            "cargo test --workspace --locked --lib --bins",
            "cargo nextest run --workspace --locked --lib --bins",
        );
    let declaration = serde_json::json!({"ci":{"recordOnlySkip":true,"rust":{
        "workspaces":["tools"],"testRunner":"nextest"
    }}});
    let mut files = TOOLS_WORKSPACE.to_vec();
    files.push((
        "tools/.config/nextest.toml",
        "[profile.default]\nfail-fast = false\n",
    ));
    let coverage = [
        "rust:2",
        "rust:4",
        "rust:5",
        "rust:6",
        "cargo:tools/Cargo.toml",
        "cargo:tools/Cargo.lock",
        "config:tools/rust-toolchain.toml",
        "config:tools/.config/nextest.toml",
    ];
    let output = check_fixture(&workflow, declaration.clone(), &files, &coverage);
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let changed = workflow.replace("checksum: true", "checksum: false");
    let output = check_fixture(&changed, declaration.clone(), &files, &coverage);
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stderr).contains("ci-develop.yml:rust:1"));
    files.last_mut().unwrap().1 = "[profile.default]\nfail-fast = false\nrunner = 'sh'\n";
    let output = check_fixture(&workflow, declaration, &files, &coverage);
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stderr).contains("unresolved nextest configuration"));
}

#[test]
fn exact_workflow_still_rejects_unproven_rust_source() {
    let mut files = TOOLS_WORKSPACE.to_vec();
    files.extend([
        (
            "tools/demo/Cargo.toml",
            "[package]\nname = 'demo'\nversion = '0.1.0'\n",
        ),
        ("tools/demo/src/lib.rs", "pub fn unknown_source() {}\n"),
    ]);
    let output = check_fixture(
        SAMPLE_REPO,
        serde_json::json!({"ci":{"recordOnlySkip":true,"rust":{"workspaces":["tools"]}}}),
        &files,
        TOOLS_COVERAGE,
    );
    assert_eq!(output.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("Rust source requires an adapter parser")
    );
}
