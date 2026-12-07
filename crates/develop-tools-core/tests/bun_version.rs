use std::{
    fs,
    process::{Command, Output},
};

fn run(mise: Option<&[u8]>, legacy: Option<&[u8]>, args: &[&str]) -> Output {
    let root = tempfile::tempdir().unwrap();
    if let Some(bytes) = mise {
        fs::create_dir(root.path().join(".config")).unwrap();
        fs::write(root.path().join(".config/mise.toml"), bytes).unwrap();
    }
    if let Some(bytes) = legacy {
        fs::write(root.path().join(".tool-versions"), bytes).unwrap();
    }
    fs::write(
        root.path().join("package.json"),
        r#"{"engines":{"bun":"9.9.9"}}"#,
    )
    .unwrap();
    Command::new(env!("CARGO_BIN_EXE_develop-tools"))
        .current_dir(root.path())
        .env_clear()
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn prints_only_the_fixed_version_before_bun_is_installed() {
    for (mise, legacy) in [
        (Some(b"[tools]\nbun = '01.2.3'".as_slice()), None),
        (None, Some(b"nodejs 20\rbun\x1f01.2.3 # comment".as_slice())),
        (
            Some(b"[tools]\nbun = '01.2.3'".as_slice()),
            Some(b"bun 01.2.3\r\n".as_slice()),
        ),
    ] {
        let result = run(mise, legacy, &["bun-version"]);
        assert_eq!(result.status.code(), Some(0), "{result:?}");
        assert_eq!(result.stdout, b"01.2.3\n");
        assert!(result.stderr.is_empty());
    }
}

#[test]
fn rejects_unusable_declarations_without_printing_a_version() {
    let valid_mise = b"[tools]\nbun = '1.2.3'".as_slice();
    let valid_legacy = b"bun 1.2.3".as_slice();
    for (mise, legacy, code) in [
        (None, None, "bun_version_missing"),
        (
            Some(b"\xff".as_slice()),
            Some(valid_legacy),
            "bun_version_read_failed",
        ),
        (
            Some(b"[tools".as_slice()),
            Some(valid_legacy),
            "bun_version_mise_toml_invalid",
        ),
        (
            Some(b"[tools]\nbun = ['1.2.3']".as_slice()),
            Some(valid_legacy),
            "bun_version_mise_declaration_invalid",
        ),
        (
            Some(b"[tools]\nnode = '20'".as_slice()),
            Some(valid_legacy),
            "bun_version_mise_declaration_invalid",
        ),
        (
            Some(valid_mise),
            Some(b"\xff".as_slice()),
            "bun_version_read_failed",
        ),
        (
            Some(valid_mise),
            Some(b"bun latest".as_slice()),
            "bun_version_legacy_declaration_invalid",
        ),
        (
            Some(valid_mise),
            Some(b"bun 1.2.3 extra".as_slice()),
            "bun_version_legacy_declaration_invalid",
        ),
        (
            Some(valid_mise),
            Some(b"bun 1.2.3\x1cbun 1.2.3".as_slice()),
            "bun_version_legacy_duplicate",
        ),
        (
            Some(valid_mise),
            Some(b"bun 1.2.4".as_slice()),
            "bun_version_conflict",
        ),
    ] {
        let result = run(mise, legacy, &["bun-version"]);
        assert_eq!(result.status.code(), Some(1), "{result:?}");
        assert!(result.stdout.is_empty());
        assert!(
            String::from_utf8_lossy(&result.stderr).starts_with(&format!("{code}: ")),
            "{result:?}"
        );
    }
}

#[test]
fn rejects_extra_arguments_before_reading_declarations() {
    let result = run(None, None, &["bun-version", ".config/mise.toml"]);
    assert_eq!(result.status.code(), Some(2));
    assert!(result.stdout.is_empty());
    assert!(result.stderr.starts_with(b"bun_version_usage: "));
}
