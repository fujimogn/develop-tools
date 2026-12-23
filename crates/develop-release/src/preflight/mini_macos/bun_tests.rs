//! Run the remote payload locally, replacing only host tools and downloads.
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Output};

fn executable(path: &Path, body: &str) {
    fs::write(path, body).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

fn git(root: &Path, args: &[&str]) -> String {
    let out = develop_tools_core::git(root).args(args).output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

fn payload(bun: bool, mise_pin: Option<&str>, legacy_pin: Option<&str>) -> Output {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let root = home.join("Develop/sample");
    let bin = home.join(".cargo/bin");
    fs::create_dir_all(root.join(".claude/worktrees")).unwrap();
    fs::create_dir_all(root.join(".config")).unwrap();
    fs::create_dir_all(&bin).unwrap();
    let expected = if bun { "1.2.3" } else { "0.0.1" };
    let manifest = serde_json::json!({"platformCheck": {
        "bun": bun,
        "setup": format!("test \"$(bun --version)\" = {expected}"),
        "command": ["bun", "--version"]
    }});
    fs::write(
        root.join(".config/develop-tools.json"),
        manifest.to_string(),
    )
    .unwrap();
    if let Some(pin) = mise_pin {
        fs::write(
            root.join(".config/mise.toml"),
            format!("[tools]\nbun = \"{pin}\"\n"),
        )
        .unwrap();
    }
    if let Some(pin) = legacy_pin {
        fs::write(root.join(".tool-versions"), format!("bun {pin}\n")).unwrap();
    }
    git(&root, &["init", "-q"]);
    git(&root, &["config", "user.name", "Fixture"]);
    git(&root, &["config", "user.email", "fixture@example.invalid"]);
    git(
        &root,
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/example/sample",
        ],
    );
    git(&root, &["add", "."]);
    git(&root, &["commit", "-qm", "candidate"]);
    let sha = git(&root, &["rev-parse", "HEAD"]);
    executable(
        &bin.join("uname"),
        "#!/bin/sh\ncase $1 in -s) echo Darwin;; -m) echo arm64;; esac\n",
    );
    executable(
        &bin.join("rustc"),
        "#!/bin/sh\necho 'host: aarch64-apple-darwin'\n",
    );
    executable(&bin.join("bun"), "#!/bin/sh\necho 0.0.1\n");
    executable(
        &bin.join("mise"),
        r#"#!/bin/sh
set -eu
[ "$1" = -C ] && [ "$2" = / ] && shift 2
case "$1" in
  install)
    [ "$2" = bun@1.2.3 ] || exit 41
    mkdir -p "$HOME/pinned/bin"
    printf '#!/bin/sh\necho 1.2.3\n' > "$HOME/pinned/bin/bun"
    chmod +x "$HOME/pinned/bin/bun"
    ;;
  where) printf '%s\n' "$HOME/pinned" ;;
  *) exit 42 ;;
esac
"#,
    );
    let mut command = Command::new("/bin/bash");
    develop_tools_core::strip_git_env(&mut command);
    command
        .args(["-c", &super::script(), "--", "-", "-", "0"])
        .arg(root.parent().unwrap())
        .args(["example/sample", &sha])
        .env("HOME", home)
        .env(
            "PATH",
            format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()),
        )
        .current_dir(home)
        .output()
        .unwrap()
}

#[test]
fn mini_bun_pin_is_available_to_setup_and_command() {
    for (mise, legacy) in [(Some("1.2.3"), None), (None, Some("1.2.3"))] {
        let out = payload(true, mise, legacy);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let result: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        let stages = result["stages"].as_array().unwrap();
        assert_eq!(
            stages
                .iter()
                .map(|stage| stage["name"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["bun", "setup", "command"]
        );
        assert!(stages.iter().all(|stage| stage["exit"] == 0));
        assert!(String::from_utf8_lossy(&out.stderr).contains("1.2.3"));
    }
}

#[test]
fn mini_bun_disabled_does_not_resolve_or_replace_the_host_bun() {
    let out = payload(false, Some("not-a-version"), None);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let result: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(result["stages"].as_array().unwrap().len(), 2);
    assert!(String::from_utf8_lossy(&out.stderr).contains("0.0.1"));
}

#[test]
fn mini_bun_invalid_pins_and_install_failures_stop_before_setup() {
    for (mise, legacy, exit) in [
        (None, None, 1),
        (Some("1.2.3"), Some("1.2.4"), 1),
        (Some("1.2.4"), None, 41),
    ] {
        let out = payload(true, mise, legacy);
        assert_eq!(
            out.status.code(),
            Some(1),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let result: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        let stages = result["stages"].as_array().unwrap();
        assert_eq!(stages.len(), 1);
        assert_eq!(stages[0]["name"], "bun");
        assert_eq!(stages[0]["exit"], exit);
    }
}
