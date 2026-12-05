use std::{
    fs,
    path::Path,
    process::{Command, Output},
};
use tempfile::tempdir;

const COMPARISON: &str = r#"
kind = "comparison"
title = "Request handling"
subtitle = "Repeated local fixture"
metric = "Latency"
unit = "ms"
summary = "speedup"
before = { value = 1.2, source = "records.md:1" }
after = { value = 0.8, source = "records.md:2" }
aa = { value = 0.4, source = "records.md:3" }
"#;

fn run(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_evidence-figure"))
        .current_dir(root)
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn generates_a_figure_and_detects_stale_svg_without_writing() {
    let directory = tempdir().unwrap();
    let root = directory.path();
    fs::write(root.join("latency.toml"), COMPARISON).unwrap();

    let generated = run(root, &["latency.toml", "latency.svg"]);
    assert!(
        generated.status.success(),
        "{}",
        String::from_utf8_lossy(&generated.stderr)
    );
    let svg = fs::read_to_string(root.join("latency.svg")).unwrap();
    assert!(svg.contains("差は A/A 幅内"));
    assert!(run(root, &["check-dir", "."]).status.success());

    fs::write(root.join("latency.svg"), "edited SVG").unwrap();
    let checked = run(root, &["check-dir", "."]);
    assert_eq!(checked.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&checked.stderr).contains("evidence_figure_stale"));
    assert_eq!(fs::read(root.join("latency.svg")).unwrap(), b"edited SVG");
}

#[test]
fn uses_paired_differences_at_the_exact_decimal_boundary() {
    let directory = tempdir().unwrap();
    let root = directory.path();
    let a = r#"ab = { value = 0.4000000000000000001, source = "records.md:4" }
ba = { value = 0.4, source = "records.md:5" }
"#;
    let input = format!("{COMPARISON}{a}");
    fs::write(root.join("latency.toml"), &input).unwrap();
    assert!(run(root, &["latency.toml", "latency.svg"]).status.success());
    let uncertain = fs::read_to_string(root.join("latency.svg")).unwrap();
    assert!(uncertain.contains("A/A 幅を超える差は両順で確認できず"));

    let confirmed = input.replace(
        "ba = { value = 0.4,",
        "ba = { value = 0.4000000000000000001,",
    );
    fs::write(root.join("latency.toml"), confirmed).unwrap();
    assert!(run(root, &["latency.toml", "latency.svg"]).status.success());
    let svg = fs::read_to_string(root.join("latency.svg")).unwrap();
    assert!(svg.contains("約 1.50 倍高速"));
}

#[test]
fn rejects_non_plain_decimals_and_overflow_without_replacing_output() {
    let directory = tempdir().unwrap();
    let root = directory.path();
    fs::write(root.join("latency.svg"), "existing output").unwrap();
    for (value, code) in [
        ("1e-1", "evidence_figure_number_format"),
        (
            "0.000000000000000000000000000000000000001",
            "evidence_figure_number_range",
        ),
    ] {
        let input = COMPARISON.replace("aa = { value = 0.4,", &format!("aa = {{ value = {value},"));
        fs::write(root.join("latency.toml"), input).unwrap();
        let result = run(root, &["latency.toml", "latency.svg"]);
        assert_eq!(result.status.code(), Some(1));
        assert!(String::from_utf8_lossy(&result.stderr).contains(code));
        assert_eq!(
            fs::read(root.join("latency.svg")).unwrap(),
            b"existing output"
        );
    }
}

#[test]
fn reports_both_kinds_of_missing_pair() {
    let directory = tempdir().unwrap();
    let root = directory.path();
    fs::write(root.join("latency.toml"), COMPARISON).unwrap();
    let missing_svg = run(root, &["check-dir", "."]);
    assert_eq!(missing_svg.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&missing_svg.stderr).contains("evidence_figure_missing_svg"));
    assert!(!root.join("latency.svg").exists());

    fs::remove_file(root.join("latency.toml")).unwrap();
    fs::write(root.join("latency.svg"), "unpaired").unwrap();
    let missing_toml = run(root, &["check-dir", "."]);
    assert_eq!(missing_toml.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&missing_toml.stderr).contains("evidence_figure_missing_toml"));
    assert_eq!(fs::read(root.join("latency.svg")).unwrap(), b"unpaired");
}

#[test]
fn preserves_layout_order_and_escapes_labels() {
    let directory = tempdir().unwrap();
    let root = directory.path();
    let input = r#"
kind = "layout"
title = "Local workspace"
subtitle = "Development layout"
caption = "Work files refer to stored data"

[[regions]]
role = "working"
name = "Temporary"
boxes = ["Source & cache", "Build output"]

[[regions]]
role = "persistent"
name = "Persistent"
boxes = ["Reference data"]
"#;
    fs::write(root.join("layout.toml"), input).unwrap();
    assert!(run(root, &["layout.toml", "layout.svg"]).status.success());
    let svg = fs::read_to_string(root.join("layout.svg")).unwrap();
    assert!(svg.find("Source &amp; cache").unwrap() < svg.find("Build output").unwrap());
    assert!(svg.find("Temporary").unwrap() < svg.find("Persistent").unwrap());
    assert!(run(root, &["check-dir", "."]).status.success());
}

#[cfg(unix)]
#[test]
fn refuses_a_symbolic_output_and_preserves_a_hard_linked_source() {
    let directory = tempdir().unwrap();
    let root = directory.path();
    let source = root.join("latency.toml");
    let output = root.join("latency.svg");
    fs::write(&source, COMPARISON).unwrap();
    std::os::unix::fs::symlink(&source, &output).unwrap();
    assert_eq!(
        run(root, &["latency.toml", "latency.svg"]).status.code(),
        Some(1)
    );
    assert!(output.symlink_metadata().unwrap().is_symlink());
    fs::remove_file(&output).unwrap();

    fs::hard_link(&source, &output).unwrap();
    assert!(run(root, &["latency.toml", "latency.svg"]).status.success());
    assert_eq!(fs::read_to_string(&source).unwrap(), COMPARISON);
    assert!(run(root, &["check-dir", "."]).status.success());
}
