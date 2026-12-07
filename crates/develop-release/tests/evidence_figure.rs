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

const NO_AA: &str = r#"
kind = "comparison-no-aa"
title = "陶都 v0.3.0 の対局記録の保持"
subtitle = "fake 棋譜 10,000 局・256 手"
metric = "最大 RSS の中央値"
unit = "KiB"
before = { value = 233036, source = "docs/experiments/match/run-retention-after-ack.md:7-12" }
after = { value = 16516, source = "docs/experiments/match/run-retention-after-ack.md:7-12" }
"#;

const NO_AA_NOTICE: &str = "A/A の幅は未採取。差の大きさは判定していない";

const MATCH: &str = r#"
kind = "match"
title = "陶都 v0.4.3 の版判定"
subtitle = "候補 3e2021b5 と v0.4.2"
conditions = "Fischer 10 秒＋100 ms/手、4 組×25 時帯"
conditions_source = "docs/experiments/match/v043-strength-match.md:396-398"
wins = 128
losses = 69
draws = 3
counts_source = "docs/experiments/match/v043-strength-match.md:416"
"#;

const INTERVAL: &str = r#"
interval = { rate = "score_rate", level = 95, lower = 57.69, upper = 71.81, method = "25 時帯の名目 t 区間", source = "docs/experiments/match/v043-strength-match.md:416" }
"#;

const REGISTERED_RESULT: &str = r#"
verdict = { value = "改善", protocol_source = "docs/experiments/match/v043-strength-match.md:31-44", source = "docs/experiments/match/v043-strength-match.md:416" }
"#;

#[test]
fn generates_touto_v030_without_an_aa_verdict() {
    let directory = tempdir().unwrap();
    let root = directory.path();
    fs::write(root.join("v030.toml"), NO_AA).unwrap();
    let generated = run(root, &["v030.toml", "v030.svg"]);
    assert!(generated.status.success(), "{:?}", generated);
    let svg = fs::read_to_string(root.join("v030.svg")).unwrap();
    for text in [
        "233036 KiB",
        "16516 KiB",
        "run-retention-after-ack.md:7-12",
        NO_AA_NOTICE,
    ] {
        assert!(svg.contains(text), "{text}");
    }
    for text in ["幅内", "幅超", "高速"] {
        assert!(!svg.contains(text), "{text}");
    }
    assert!(run(root, &["check-dir", "."]).status.success());
    let edited = svg.replace(NO_AA_NOTICE, "");
    fs::write(root.join("v030.svg"), &edited).unwrap();
    let checked = run(root, &["check-dir", "."]);
    assert_eq!(checked.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&checked.stderr).contains("evidence_figure_stale"));
    assert_eq!(fs::read_to_string(root.join("v030.svg")).unwrap(), edited);
}

#[test]
fn rejects_untraceable_comparison_and_aa_verdict_fields() {
    for (input, field) in [
        (NO_AA.replace("after = { value = 16516, source = \"docs/experiments/match/run-retention-after-ack.md:7-12\" }", "after = { value = 16516 }"), "after.source"),
        (format!("{NO_AA}aa = {{ value = 0, source = \"record.md:1\" }}"), "aa"),
        (format!("{NO_AA}summary = \"speedup\""), "summary"),
        (format!("{NO_AA}verdict = \"幅外\""), "verdict"),
    ] {
        assert_invalid_kind(&input, field);
    }
}

#[test]
fn generates_touto_v043_with_the_interval_labeled_as_score_rate() {
    let directory = tempdir().unwrap();
    let root = directory.path();
    fs::write(root.join("v043.toml"), format!("{MATCH}{INTERVAL}")).unwrap();

    let generated = run(root, &["v043.toml", "v043.svg"]);
    assert!(generated.status.success(), "{:?}", generated);
    let svg = fs::read_to_string(root.join("v043.svg")).unwrap();
    for text in [
        "Fischer 10 秒＋100 ms/手、4 組×25 時帯",
        "128 勝",
        "69 敗",
        "3 分",
        "勝率 64.00%",
        "得点率 95% 信頼区間",
        "57.69%",
        "71.81%",
        "25 時帯の名目 t 区間",
        "v043-strength-match.md:396-398",
        "v043-strength-match.md:416",
    ] {
        assert!(svg.contains(text), "{text}");
    }
    assert!(run(root, &["check-dir", "."]).status.success());
    let edited = svg.replace("得点率 95% 信頼区間", "");
    fs::write(root.join("v043.svg"), &edited).unwrap();
    let checked = run(root, &["check-dir", "."]);
    assert_eq!(checked.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&checked.stderr).contains("evidence_figure_stale"));
    assert_eq!(fs::read_to_string(root.join("v043.svg")).unwrap(), edited);
}

#[test]
fn displays_the_registered_verdict_with_both_sources() {
    let directory = tempdir().unwrap();
    let root = directory.path();
    fs::write(
        root.join("v043.toml"),
        format!("{MATCH}{REGISTERED_RESULT}"),
    )
    .unwrap();
    let generated = run(root, &["v043.toml", "v043.svg"]);
    assert!(generated.status.success(), "{:?}", generated);
    let svg = fs::read_to_string(root.join("v043.svg")).unwrap();
    assert!(svg.contains("判定結果：改善"));
    assert!(svg.contains("v043-strength-match.md:31-44"));
    assert!(svg.contains("v043-strength-match.md:416"));
}

#[test]
fn rejects_missing_match_fields_or_an_unregistered_verdict() {
    let without = |field: &str| {
        MATCH
            .lines()
            .filter(|line| !line.starts_with(field))
            .collect::<Vec<_>>()
            .join("\n")
    };
    for (input, field) in [
        (
            format!("{}{INTERVAL}", without("conditions =")),
            "conditions",
        ),
        (
            format!("{}{INTERVAL}", without("counts_source")),
            "counts_source",
        ),
        (format!("{}{INTERVAL}", without("draws")), "draws"),
        (MATCH.to_owned(), "interval"),
        (
            format!("{MATCH}verdict = {{ value = \"改善\", source = \"match.md:1\" }}"),
            "verdict.protocol_source",
        ),
        (format!("{MATCH}{INTERVAL}{REGISTERED_RESULT}"), "verdict"),
        (
            format!("{MATCH}{}", INTERVAL.replace("57.69", "72.00")),
            "interval",
        ),
        (
            format!("{MATCH}{}", INTERVAL.replace("57.69", "-0.01")),
            "interval",
        ),
        (
            format!("{}{INTERVAL}", MATCH.replace("wins = 128", "wins = -1")),
            "wins",
        ),
        (
            format!(
                "{}{INTERVAL}",
                MATCH
                    .replace("128", "0")
                    .replace("69", "0")
                    .replace("draws = 3", "draws = 0")
            ),
            "games",
        ),
    ] {
        assert_invalid_kind(&input, field);
    }
}

fn assert_invalid_kind(input: &str, field: &str) {
    let directory = tempdir().unwrap();
    let root = directory.path();
    fs::write(root.join("figure.toml"), input).unwrap();
    fs::write(root.join("figure.svg"), "existing output").unwrap();
    let output = run(root, &["figure.toml", "figure.svg"]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("evidence_figure_invalid_input"), "{stderr}");
    assert!(stderr.contains(field), "expected {field}: {stderr}");
    assert_eq!(
        fs::read(root.join("figure.svg")).unwrap(),
        b"existing output"
    );
}
