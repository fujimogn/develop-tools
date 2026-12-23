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

#[cfg(unix)]
#[test]
fn check_dir_rejects_a_symbolic_single_output() {
    let directory = tempdir().unwrap();
    let root = directory.path();
    fs::write(root.join("latency.toml"), COMPARISON).unwrap();
    assert!(run(root, &["latency.toml", "latency.svg"]).status.success());
    fs::rename(root.join("latency.svg"), root.join("rendered")).unwrap();
    std::os::unix::fs::symlink("rendered", root.join("latency.svg")).unwrap();
    let result = run(root, &["check-dir", "."]);
    assert_eq!(result.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&result.stderr).contains("regular output file"));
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

const HUB: &str = include_str!("fixtures/evidence-figure/formation-topology.toml");
const NESTED: &str = include_str!("fixtures/evidence-figure/worker-machine.toml");

#[test]
fn renders_readme_topologies_in_both_themes_and_checks_the_bytes() {
    let directory = tempdir().unwrap();
    let root = directory.path();
    for (stem, input, labels) in [
        (
            "formation-topology",
            HUB,
            ["SQLite or PostgreSQL", "Direct TLS", "Member machine B"],
        ),
        (
            "worker-machine",
            NESTED,
            ["Herdr", "Pane B", "Turn-start evidence"],
        ),
    ] {
        let source = format!("{stem}.toml");
        fs::write(root.join(&source), input).unwrap();
        let generated = run(root, &["render-pair", &source]);
        assert!(generated.status.success(), "{generated:?}");
        let light = fs::read_to_string(root.join(format!("{stem}-light.svg"))).unwrap();
        let dark = fs::read_to_string(root.join(format!("{stem}-dark.svg"))).unwrap();
        let bar = |svg: &str| {
            svg.lines()
                .find(|line| line.contains(r#"id="heading-accent""#))
                .unwrap()
                .to_owned()
        };
        assert!(bar(&light).contains(r##"fill="#9b229f""##));
        assert_ne!(bar(&light), bar(&dark));
        assert!(bar(&dark).contains(r##"fill="#c37ac5""##));
        for svg in [&light, &dark] {
            assert!(svg.contains("<desc id="));
            assert!(svg.contains("system-ui, sans-serif"));
            assert!(!svg.contains("Gradient"));
            for label in labels {
                assert!(svg.contains(label), "missing {label}");
            }
        }
        let regenerated = run(root, &["render-pair", &source]);
        assert!(regenerated.status.success(), "{regenerated:?}");
        assert_eq!(
            fs::read_to_string(root.join(format!("{stem}-light.svg"))).unwrap(),
            light
        );
        assert_eq!(
            fs::read_to_string(root.join(format!("{stem}-dark.svg"))).unwrap(),
            dark
        );
    }
    let checked = run(root, &["check-dir", "."]);
    assert!(checked.status.success(), "{checked:?}");
}

#[test]
fn preserves_existing_single_layout_bytes_in_a_mixed_directory() {
    let directory = tempdir().unwrap();
    let root = directory.path();
    for (stem, toml, golden) in [
        (
            "build-and-install",
            include_str!("fixtures/evidence-figure/build-and-install.toml"),
            include_bytes!("fixtures/evidence-figure/build-and-install.svg").as_slice(),
        ),
        (
            "data-workflows",
            include_str!("fixtures/evidence-figure/data-workflows.toml"),
            include_bytes!("fixtures/evidence-figure/data-workflows.svg").as_slice(),
        ),
    ] {
        let input = format!("{stem}.toml");
        let output = format!("{stem}.svg");
        fs::write(root.join(&input), toml).unwrap();
        let result = run(root, &[&input, &output]);
        assert!(result.status.success(), "{result:?}");
        assert_eq!(fs::read(root.join(output)).unwrap(), golden);
    }
    fs::write(root.join("diagram.toml"), HUB).unwrap();
    let generated = run(root, &["render-pair", "diagram.toml"]);
    assert!(generated.status.success(), "{generated:?}");
    let checked = run(root, &["check-dir", "."]);
    assert!(checked.status.success(), "{checked:?}");
}

#[test]
fn checks_pair_failures_without_rewriting_files() {
    let directory = tempdir().unwrap();
    let root = directory.path();
    fs::write(root.join("diagram.toml"), HUB).unwrap();
    let generated = run(root, &["render-pair", "diagram.toml"]);
    assert!(generated.status.success(), "{generated:?}");
    let dark = root.join("diagram-dark.svg");
    let original = fs::read(&dark).unwrap();

    fs::remove_file(&dark).unwrap();
    let missing = run(root, &["check-dir", "."]);
    assert_eq!(missing.status.code(), Some(1), "{missing:?}");
    let message = String::from_utf8_lossy(&missing.stderr);
    assert!(
        message.contains("evidence_figure_missing_svg") && message.contains("diagram-dark.svg")
    );
    assert!(message.contains("Regenerate: evidence-figure render-pair"));
    assert!(!dark.exists());

    fs::write(&dark, "stale").unwrap();
    let stale = run(root, &["check-dir", "."]);
    assert_eq!(stale.status.code(), Some(1), "{stale:?}");
    assert!(String::from_utf8_lossy(&stale.stderr).contains("evidence_figure_stale"));
    assert_eq!(fs::read(&dark).unwrap(), b"stale");

    fs::write(&dark, original).unwrap();
    fs::write(root.join("diagram.svg"), "unowned").unwrap();
    let unowned = run(root, &["check-dir", "."]);
    assert_eq!(unowned.status.code(), Some(1), "{unowned:?}");
    assert!(String::from_utf8_lossy(&unowned.stderr).contains("evidence_figure_unexpected_svg"));
    assert_eq!(fs::read(root.join("diagram.svg")).unwrap(), b"unowned");
}

#[test]
fn pair_generation_rejects_invalid_input_or_collisions_before_writing() {
    let directory = tempdir().unwrap();
    let root = directory.path();
    let source = root.join("diagram.toml");
    let light = root.join("diagram-light.svg");
    let dark = root.join("diagram-dark.svg");
    fs::write(&light, "light sentinel").unwrap();
    fs::write(&dark, "dark sentinel").unwrap();
    for input in [
        HUB.replace("#9b229f", "url(#paint)"),
        HUB.replace("light-dark", "dark"),
        HUB.replace("role =", "unknown ="),
        HUB.split("[[nodes]]")
            .take(2)
            .collect::<Vec<_>>()
            .join("[[nodes]]"),
        NESTED.replace("hook =", "extra ="),
    ] {
        fs::write(&source, input).unwrap();
        let result = run(root, &["render-pair", "diagram.toml"]);
        assert_eq!(result.status.code(), Some(1), "{result:?}");
        assert!(String::from_utf8_lossy(&result.stderr).contains("evidence_figure_invalid_input"));
        assert_eq!(fs::read(&light).unwrap(), b"light sentinel");
        assert_eq!(fs::read(&dark).unwrap(), b"dark sentinel");
    }
    fs::write(&source, HUB).unwrap();
    fs::write(root.join("diagram-light.toml"), COMPARISON).unwrap();
    for args in [
        &["render-pair", "diagram.toml"][..],
        &["check-dir", "."][..],
    ] {
        let result = run(root, args);
        assert_eq!(result.status.code(), Some(1), "{result:?}");
        assert!(
            String::from_utf8_lossy(&result.stderr).contains("evidence_figure_output_collision")
        );
        assert_eq!(fs::read(&light).unwrap(), b"light sentinel");
        assert_eq!(fs::read(&dark).unwrap(), b"dark sentinel");
    }

    // This sibling owns a different pair, so its stem is not an output conflict.
    fs::write(root.join("diagram-light.toml"), NESTED).unwrap();
    for source in ["diagram-light.toml", "diagram.toml"] {
        let result = run(root, &["render-pair", source]);
        assert!(result.status.success(), "{result:?}");
    }
    let result = run(root, &["check-dir", "."]);
    assert!(result.status.success(), "{result:?}");
}

#[cfg(unix)]
#[test]
fn pair_generation_rejects_an_unsafe_destination_before_touching_either() {
    let directory = tempdir().unwrap();
    let root = directory.path();
    fs::write(root.join("diagram.toml"), HUB).unwrap();
    fs::write(root.join("diagram-light.svg"), "existing output").unwrap();
    std::os::unix::fs::symlink("diagram.toml", root.join("diagram-dark.svg")).unwrap();
    let result = run(root, &["render-pair", "diagram.toml"]);
    assert_eq!(result.status.code(), Some(1), "{result:?}");
    assert!(String::from_utf8_lossy(&result.stderr).contains("regular output file"));
    assert_eq!(
        fs::read(root.join("diagram-light.svg")).unwrap(),
        b"existing output"
    );
    assert_eq!(fs::read_to_string(root.join("diagram.toml")).unwrap(), HUB);
}

#[test]
fn a_topology_without_theme_uses_the_existing_single_output_entry() {
    let directory = tempdir().unwrap();
    let root = directory.path();
    let input = NESTED
        .replace("[theme]\nmode = \"light-dark\"\naccent = \"#9b229f\"\n", "")
        .replace("Pane A", "Pane & A");
    fs::write(root.join("single.toml"), input).unwrap();

    let pair = run(root, &["render-pair", "single.toml"]);
    assert_eq!(pair.status.code(), Some(1), "{pair:?}");
    let result = run(root, &["single.toml", "single.svg"]);
    assert!(result.status.success(), "{result:?}");
    assert!(
        fs::read_to_string(root.join("single.svg"))
            .unwrap()
            .contains("Pane &amp; A")
    );
    assert!(!root.join("single-light.svg").exists());
    assert!(run(root, &["check-dir", "."]).status.success());
}

#[test]
fn keeps_full_width_topology_labels_inside_their_boxes() {
    let directory = tempdir().unwrap();
    let root = directory.path();
    for (input, field, original, maximum) in [
        (
            NESTED,
            "summary",
            "Observes panes and delivers Messages via eligible routes",
            48,
        ),
        (HUB, "member", "Coordinator pane", 11),
        (NESTED, "member", "Claude Code", 13),
        (NESTED, "hook", "Hook", 13),
        (NESTED, "return_label", "Turn-start evidence", 24),
    ] {
        let literal = format!(r#""{original}""#);
        let label = |count| format!(r#""{}""#, "幅".repeat(count));
        let source = root.join("diagram.toml");
        fs::write(&source, input.replacen(&literal, &label(maximum), 1)).unwrap();
        let result = run(root, &["render-pair", "diagram.toml"]);
        assert!(result.status.success(), "{field}: {result:?}");
        let light = root.join("diagram-light.svg");
        let dark = root.join("diagram-dark.svg");
        let before = (fs::read(&light).unwrap(), fs::read(&dark).unwrap());

        fs::write(&source, input.replacen(&literal, &label(maximum + 1), 1)).unwrap();
        let result = run(root, &["render-pair", "diagram.toml"]);
        assert_eq!(result.status.code(), Some(1), "{field}: {result:?}");
        let error = String::from_utf8_lossy(&result.stderr);
        assert!(
            error.contains("evidence_figure_invalid_input") && error.contains(field),
            "{error}"
        );
        assert_eq!(
            (fs::read(&light).unwrap(), fs::read(&dark).unwrap()),
            before
        );
    }
}

#[test]
fn reports_orphaned_themes_with_the_unsuffixed_source_and_preserves_files() {
    let directory = tempdir().unwrap();
    let root = directory.path();
    let source = root.join("diagram.toml");
    for (theme, source_exists) in [("light", false), ("dark", true)] {
        let output = format!("diagram-{theme}.svg");
        fs::write(root.join(&output), "theme").unwrap();
        if source_exists {
            fs::write(&source, COMPARISON).unwrap();
        }

        let result = run(root, &["check-dir", "."]);
        assert_eq!(result.status.code(), Some(1), "{result:?}");
        let error = String::from_utf8_lossy(&result.stderr);
        assert!(
            error.contains(&output) && error.contains("diagram.toml"),
            "{error}"
        );
        assert!(error.contains("render-pair"), "{error}");
        if !source_exists {
            assert!(error.contains("diagram-light.toml"), "{error}");
        }
        assert_eq!(fs::read(root.join(&output)).unwrap(), b"theme");
        assert!(!root.join("diagram.svg").exists());
        fs::remove_file(root.join(output)).unwrap();
    }
}

#[test]
fn enforces_inclusive_upper_bounds_for_topology_arrays() {
    let directory = tempdir().unwrap();
    let root = directory.path();
    let node = "\n[[nodes]]\nname = \"Host\"\nrole = \"Worker\"\nmembers = [\"Member\"]\n";
    let child = "\n[[children]]\nname = \"Pane\"\nmember = \"Member\"\nhook = \"Hook\"\n";
    let valid_members = HUB.replacen(
        "[\"Coordinator pane\"]",
        "[\"Coordinator pane\", \"Second\"]",
        1,
    );
    let excess_members = HUB.replacen(
        "[\"Coordinator pane\"]",
        "[\"Coordinator pane\", \"Second\", \"Third\"]",
        1,
    );
    for (field, valid, invalid) in [
        (
            "nodes",
            format!("{HUB}{node}"),
            format!("{HUB}{node}{node}"),
        ),
        ("members", valid_members, excess_members),
        (
            "children",
            format!("{NESTED}{child}"),
            format!("{NESTED}{child}{child}"),
        ),
    ] {
        let source = root.join("diagram.toml");
        let light = root.join("diagram-light.svg");
        fs::write(&source, valid).unwrap();
        let result = run(root, &["render-pair", "diagram.toml"]);
        assert!(result.status.success(), "{field}: {result:?}");
        let before = fs::read(&light).unwrap();
        fs::write(&source, invalid).unwrap();
        let result = run(root, &["render-pair", "diagram.toml"]);
        assert_eq!(result.status.code(), Some(1), "{field}: {result:?}");
        let error = String::from_utf8_lossy(&result.stderr);
        assert!(
            error.contains("evidence_figure_invalid_input") && error.contains(field),
            "{error}"
        );
        assert_eq!(fs::read(&light).unwrap(), before);
    }
}

#[test]
fn reports_unexpected_single_svg_when_a_suffixed_toml_owns_its_own_pair() {
    let directory = tempdir().unwrap();
    let root = directory.path();
    for theme in ["light", "dark"] {
        let source = format!("diagram-{theme}.toml");
        fs::write(root.join(&source), HUB).unwrap();
        let result = run(root, &["render-pair", &source]);
        assert!(result.status.success(), "{result:?}");
        let output = format!("diagram-{theme}.svg");
        fs::write(root.join(&output), "unclaimed").unwrap();

        let result = run(root, &["check-dir", "."]);
        assert_eq!(result.status.code(), Some(1), "{result:?}");
        let error = String::from_utf8_lossy(&result.stderr);
        assert!(
            error.contains("evidence_figure_unexpected_svg") && error.contains(&source),
            "{error}"
        );
        assert!(
            error.contains(&output) && !error.contains("restore"),
            "{error}"
        );
        assert_eq!(fs::read(root.join(&output)).unwrap(), b"unclaimed");

        fs::remove_file(root.join(output)).unwrap();
        assert!(run(root, &["check-dir", "."]).status.success());
    }
}

// Bytes committed by repositories before the style became configurable.
const DEFAULT_GOLDENS: [(&str, &str, &[u8]); 4] = [
    (
        "comparison",
        include_str!("fixtures/evidence-figure/comparison.toml"),
        include_bytes!("fixtures/evidence-figure/comparison.svg"),
    ),
    (
        "comparison-worse",
        include_str!("fixtures/evidence-figure/comparison-worse.toml"),
        include_bytes!("fixtures/evidence-figure/comparison-worse.svg"),
    ),
    (
        "comparison-no-aa",
        include_str!("fixtures/evidence-figure/comparison-no-aa.toml"),
        include_bytes!("fixtures/evidence-figure/comparison-no-aa.svg"),
    ),
    (
        "match",
        include_str!("fixtures/evidence-figure/match.toml"),
        include_bytes!("fixtures/evidence-figure/match.svg"),
    ),
];

const LAYOUT: &str = include_str!("fixtures/evidence-figure/build-and-install.toml");

/// A repository root without a repo style.
fn repo() -> tempfile::TempDir {
    let directory = tempdir().unwrap();
    fs::create_dir(directory.path().join(".git")).unwrap();
    directory
}

fn write_style(root: &Path, theme: &str) {
    fs::create_dir_all(root.join(".config")).unwrap();
    fs::write(
        root.join(".config/evidence-figure.toml"),
        format!("[theme]\n{theme}"),
    )
    .unwrap();
}

#[test]
fn keeps_the_default_bytes_of_comparison_and_match_figures() {
    let directory = repo();
    let root = directory.path();
    for (stem, toml, golden) in DEFAULT_GOLDENS {
        let (input, output) = (format!("{stem}.toml"), format!("{stem}.svg"));
        fs::write(root.join(&input), toml).unwrap();
        let result = run(root, &[&input, &output]);
        assert!(result.status.success(), "{stem}: {result:?}");
        assert_eq!(fs::read(root.join(&output)).unwrap(), golden, "{stem}");
    }
    assert!(run(root, &["check-dir", "."]).status.success());
}

// Every role gets its own color, so a role still drawn with a default shows up.
const ALL_ROLES: &str = r##"paper = "#101010"
ink = "#111111"
muted = "#121212"
border = "#131313"
panel = "#141414"
surface = "#151515"
track = "#161616"
rule = "#171717"
neutral = "#181818"
accent = "#191919"
better = "#1a1a1a"
worse = "#1b1b1b"
unchanged = "#1c1c1c"
working = "#1d1d1d"
working_border = "#1e1e1e"
persistent = "#1f1f1f"
persistent_border = "#202020"
font = "Repo Sans, sans-serif"
frame_radius = 0
panel_radius = 3
box_radius = 2
line_width = 3
"##;

const DEFAULT_COLORS: [&str; 17] = [
    "#f8fafc", "#18283a", "#475569", "#94a3b8", "#f1f5f9", "#ffffff", "#e2e8f0", "#cbd5e1",
    "#64748b", "#0369a1", "#075985", "#9a3412", "#334155", "#e4f4eb", "#6b9d83", "#e8eef6",
    "#8298af",
];

fn assert_restyled(svg: &str, label: &str) {
    for color in DEFAULT_COLORS {
        assert!(!svg.contains(color), "{label} still draws {color}");
    }
    assert!(
        !svg.contains("Hiragino") && svg.contains("font-family=\"Repo Sans, sans-serif\""),
        "{label}"
    );
    assert!(
        !svg.contains("rx=\"19\"") && !svg.contains("stroke-width=\"2\""),
        "{label}"
    );
}

#[test]
fn a_repo_style_restyles_every_kind() {
    let directory = repo();
    let root = directory.path();
    let figures = root.join("docs/assets");
    fs::create_dir_all(&figures).unwrap();
    write_style(root, ALL_ROLES);
    let singles = DEFAULT_GOLDENS
        .iter()
        .map(|(stem, toml, _)| (*stem, (*toml).to_owned()))
        .chain([
            ("within", COMPARISON.to_owned()),
            ("layout", LAYOUT.to_owned()),
            (
                "nested",
                NESTED.replace("[theme]\nmode = \"light-dark\"\naccent = \"#9b229f\"\n", ""),
            ),
        ]);
    for (stem, toml) in singles {
        let input = figures.join(format!("{stem}.toml"));
        fs::write(&input, toml).unwrap();
        let result = run(&figures, &[&format!("{stem}.toml"), &format!("{stem}.svg")]);
        assert!(result.status.success(), "{stem}: {result:?}");
        assert_restyled(
            &fs::read_to_string(figures.join(format!("{stem}.svg"))).unwrap(),
            stem,
        );
    }
    // The figure's own accent stays; every other role follows the repo.
    fs::write(figures.join("hub.toml"), HUB).unwrap();
    let result = run(root, &["render-pair", "docs/assets/hub.toml"]);
    assert!(result.status.success(), "{result:?}");
    let light = fs::read_to_string(figures.join("hub-light.svg")).unwrap();
    assert_restyled(&light, "hub");
    assert!(light.contains("#9b229f") && light.contains("#101010"));
    assert!(run(root, &["check-dir", "docs/assets"]).status.success());
}

#[test]
fn the_figure_theme_wins_over_the_repo_style() {
    let directory = repo();
    let root = directory.path();
    write_style(
        root,
        "accent = \"#0369a1\"\npaper = \"#fefefe\"\n[theme.dark]\naccent = \"#7dd3fc\"\npaper = \"#000000\"\n",
    );
    fs::write(root.join("diagram.toml"), HUB).unwrap();
    assert!(run(root, &["render-pair", "diagram.toml"]).status.success());
    let light = fs::read_to_string(root.join("diagram-light.svg")).unwrap();
    let dark = fs::read_to_string(root.join("diagram-dark.svg")).unwrap();
    assert!(light.contains("fill: #fefefe") && light.contains(r##"fill="#9b229f""##));
    // The repo's dark accent belongs to the repo's accent, not to the figure's.
    assert!(dark.contains("fill: #000000") && dark.contains(r##"fill="#c37ac5""##));
    assert!(!dark.contains("#7dd3fc"));

    let repo_accent = HUB.replace("accent = \"#9b229f\"\n", "");
    fs::write(root.join("diagram.toml"), repo_accent).unwrap();
    assert!(run(root, &["render-pair", "diagram.toml"]).status.success());
    let light = fs::read_to_string(root.join("diagram-light.svg")).unwrap();
    let dark = fs::read_to_string(root.join("diagram-dark.svg")).unwrap();
    assert!(light.contains(r##"fill="#0369a1""##) && dark.contains(r##"fill="#7dd3fc""##));

    fs::write(
        root.join("latency.toml"),
        format!("{COMPARISON}\n[theme]\naccent = \"#222222\"\n"),
    )
    .unwrap();
    assert!(run(root, &["latency.toml", "latency.svg"]).status.success());
    let svg = fs::read_to_string(root.join("latency.svg")).unwrap();
    assert!(svg.contains("#222222") && svg.contains("#fefefe") && !svg.contains("#0369a1"));
}

#[test]
fn rejects_invalid_styles_without_writing() {
    let directory = repo();
    let root = directory.path();
    fs::write(root.join("latency.toml"), COMPARISON).unwrap();
    fs::write(root.join("latency.svg"), "existing output").unwrap();
    for (style, figure, expected) in [
        ("accent = \"#03a\"\n", "", "theme.accent"),
        ("accent = \"blue\"\n", "", "theme.accent"),
        ("shadow = \"#000000\"\n", "", "shadow"),
        ("mode = \"light-dark\"\n", "", "mode"),
        (
            "[theme.dark]\ntrack = \"#000000\"\n",
            "",
            "theme.dark field track",
        ),
        ("font = \"x\\\" onload=\\\"y\"\n", "", "theme.font"),
        ("line_width = 0\n", "", "theme.line_width"),
        ("frame_radius = 41\n", "", "theme.frame_radius"),
        ("", "[theme]\nink = \"#12345g\"\n", "theme.ink"),
        ("", "[theme]\nglow = \"#000000\"\n", "glow"),
    ] {
        write_style(root, style);
        fs::write(root.join("latency.toml"), format!("{COMPARISON}{figure}")).unwrap();
        let result = run(root, &["latency.toml", "latency.svg"]);
        assert_eq!(result.status.code(), Some(1), "{style}{figure}: {result:?}");
        let error = String::from_utf8_lossy(&result.stderr);
        assert!(
            error.contains("evidence_figure_invalid_input") && error.contains(expected),
            "{error}"
        );
        if !style.is_empty() {
            assert!(error.contains(".config/evidence-figure.toml"), "{error}");
        }
        assert_eq!(
            fs::read(root.join("latency.svg")).unwrap(),
            b"existing output"
        );
    }
    fs::write(
        root.join(".config/evidence-figure.toml"),
        "theme = 1\nextra = 2\n",
    )
    .unwrap();
    let result = run(root, &["latency.toml", "latency.svg"]);
    assert!(String::from_utf8_lossy(&result.stderr).contains("unexpected style field extra"));
}

#[test]
fn a_repo_style_change_makes_committed_figures_stale() {
    let directory = repo();
    let root = directory.path();
    let figures = root.join("figures");
    fs::create_dir(&figures).unwrap();
    write_style(root, "accent = \"#0369a1\"\n");
    fs::write(figures.join("latency.toml"), COMPARISON).unwrap();
    fs::write(figures.join("diagram.toml"), HUB).unwrap();
    assert!(
        run(&figures, &["latency.toml", "latency.svg"])
            .status
            .success()
    );
    assert!(
        run(&figures, &["render-pair", "diagram.toml"])
            .status
            .success()
    );
    assert!(run(root, &["check-dir", "figures"]).status.success());
    let before = ["latency.svg", "diagram-light.svg", "diagram-dark.svg"]
        .map(|name| fs::read(figures.join(name)).unwrap());

    for theme in ["accent = \"#0f766e\"\n", "paper = \"#ffffff\"\n"] {
        write_style(root, theme);
        let checked = run(root, &["check-dir", "figures"]);
        assert_eq!(checked.status.code(), Some(1), "{checked:?}");
        assert!(String::from_utf8_lossy(&checked.stderr).contains("evidence_figure_stale"));
        let after = ["latency.svg", "diagram-light.svg", "diagram-dark.svg"]
            .map(|name| fs::read(figures.join(name)).unwrap());
        assert_eq!(after, before);
    }
}

// Fixed labels in English and the comparison light-dark pair, fixed byte for byte.
const LOCALE_GOLDENS: [(&str, &str, &[u8]); 3] = [
    (
        "comparison-en",
        include_str!("fixtures/evidence-figure/comparison-en.toml"),
        include_bytes!("fixtures/evidence-figure/comparison-en.svg"),
    ),
    (
        "comparison-no-aa-en",
        include_str!("fixtures/evidence-figure/comparison-no-aa-en.toml"),
        include_bytes!("fixtures/evidence-figure/comparison-no-aa-en.svg"),
    ),
    (
        "match-en",
        include_str!("fixtures/evidence-figure/match-en.toml"),
        include_bytes!("fixtures/evidence-figure/match-en.svg"),
    ),
];

fn is_japanese(c: char) -> bool {
    matches!(c, '\u{3040}'..='\u{30ff}' | '\u{3400}'..='\u{9fff}' | '\u{ff00}'..='\u{ffef}')
}

#[test]
fn locale_en_draws_english_labels_and_keeps_the_bytes() {
    let directory = repo();
    let root = directory.path();
    for (stem, toml, golden) in LOCALE_GOLDENS {
        let (input, output) = (format!("{stem}.toml"), format!("{stem}.svg"));
        fs::write(root.join(&input), toml).unwrap();
        let result = run(root, &[&input, &output]);
        assert!(result.status.success(), "{stem}: {result:?}");
        let svg = fs::read(root.join(&output)).unwrap();
        assert_eq!(svg, golden, "{stem}");
        assert!(
            !String::from_utf8(svg).unwrap().chars().any(is_japanese),
            "{stem}"
        );
    }
    assert!(run(root, &["check-dir", "."]).status.success());
}

#[test]
fn locale_en_covers_every_comparison_conclusion_and_the_verdict() {
    let directory = repo();
    let root = directory.path();
    let render = |input: &str| {
        fs::write(root.join("f.toml"), input).unwrap();
        let result = run(root, &["f.toml", "f.svg"]);
        assert!(result.status.success(), "{result:?}");
        fs::read_to_string(root.join("f.svg")).unwrap()
    };
    let en = |input: &str| format!("locale = \"en\"\n{input}");
    let within = render(&en(COMPARISON));
    assert!(within.contains("Difference within A/A range"), "{within}");
    assert!(
        within.contains("A/A absolute difference 0.4 ms"),
        "{within}"
    );
    assert!(within.contains("lower is better") && within.contains(">Before<"));
    let worse = render(&en(include_str!(
        "fixtures/evidence-figure/comparison-worse.toml"
    )));
    assert!(
        worse.contains("Latency increased (beyond A/A range)"),
        "{worse}"
    );
    let paired = format!(
        "{COMPARISON}ab = {{ value = 0.4000000000000000001, source = \"records.md:4\" }}\nba = {{ value = 0.4, source = \"records.md:5\" }}\n"
    );
    let uncertain = render(&en(&paired));
    assert!(uncertain.contains("Beyond A/A range not confirmed in both orders"));
    let faster = render(&en(&COMPARISON.replace(
        "0.4, source = \"records.md:3",
        "0.1, source = \"records.md:3",
    )));
    assert!(faster.contains("1.50x faster"), "{faster}");
    let verdict = render(&en(r#"kind = "match"
title = "Verdict"
subtitle = "Candidate vs base"
conditions = "Fixed time"
conditions_source = "m.md:1"
wins = 3
losses = 2
draws = 1
counts_source = "m.md:2"
verdict = { value = "Adopted", protocol_source = "m.md:3", source = "m.md:4" }
"#));
    for label in [
        "Preregistered verdict",
        "Verdict: Adopted",
        "Preregistration source: m.md:3",
        "Verdict source: m.md:4",
        "3 wins",
        "2 losses",
        "1 draws",
        "6 games",
    ] {
        assert!(verdict.contains(label), "missing {label}");
    }
    assert!(!verdict.chars().any(is_japanese));
}

#[test]
fn locale_defaults_to_ja_and_rejects_other_values() {
    let directory = repo();
    let root = directory.path();
    let comparison = include_str!("fixtures/evidence-figure/comparison.toml");
    let golden = include_bytes!("fixtures/evidence-figure/comparison.svg");
    fs::write(
        root.join("f.toml"),
        format!("locale = \"ja\"\n{comparison}"),
    )
    .unwrap();
    assert!(run(root, &["f.toml", "f.svg"]).status.success());
    assert_eq!(fs::read(root.join("f.svg")).unwrap(), golden);

    fs::write(root.join("f.svg"), "existing output").unwrap();
    for value in ["\"fr\"", "\"EN\"", "1", "[\"en\"]"] {
        fs::write(
            root.join("f.toml"),
            format!("locale = {value}\n{comparison}"),
        )
        .unwrap();
        let result = run(root, &["f.toml", "f.svg"]);
        assert_eq!(result.status.code(), Some(1), "{value}");
        let error = String::from_utf8_lossy(&result.stderr);
        assert!(
            error.contains("evidence_figure_invalid_input") && error.contains("locale"),
            "{error}"
        );
        assert_eq!(fs::read(root.join("f.svg")).unwrap(), b"existing output");
    }
}

#[test]
fn locale_is_accepted_by_topologies_and_layout_without_changing_their_bytes() {
    let directory = repo();
    let root = directory.path();
    for (stem, input) in [("hub", HUB), ("nested", NESTED)] {
        fs::write(root.join(format!("{stem}.toml")), input).unwrap();
        assert!(
            run(root, &["render-pair", &format!("{stem}.toml")])
                .status
                .success()
        );
        let plain = fs::read(root.join(format!("{stem}-light.svg"))).unwrap();
        fs::write(
            root.join(format!("{stem}.toml")),
            format!("locale = \"en\"\n{input}"),
        )
        .unwrap();
        let result = run(root, &["render-pair", &format!("{stem}.toml")]);
        assert!(result.status.success(), "{stem}: {result:?}");
        assert_eq!(
            fs::read(root.join(format!("{stem}-light.svg"))).unwrap(),
            plain
        );
    }
    fs::write(
        root.join("layout.toml"),
        format!("locale = \"en\"\n{LAYOUT}"),
    )
    .unwrap();
    let result = run(root, &["layout.toml", "layout.svg"]);
    assert!(result.status.success(), "{result:?}");
}

#[test]
fn comparison_renders_a_light_and_dark_pair_and_checks_the_bytes() {
    let directory = repo();
    let root = directory.path();
    let input = include_str!("fixtures/evidence-figure/comparison-pair.toml");
    fs::write(root.join("comparison-pair.toml"), input).unwrap();
    let generated = run(root, &["render-pair", "comparison-pair.toml"]);
    assert!(generated.status.success(), "{generated:?}");
    let light = fs::read(root.join("comparison-pair-light.svg")).unwrap();
    let dark = fs::read(root.join("comparison-pair-dark.svg")).unwrap();
    assert_eq!(
        light,
        include_bytes!("fixtures/evidence-figure/comparison-pair-light.svg")
    );
    assert_eq!(
        dark,
        include_bytes!("fixtures/evidence-figure/comparison-pair-dark.svg")
    );
    // The light output is the single-output figure of the same TOML.
    assert_eq!(
        light,
        include_bytes!("fixtures/evidence-figure/comparison.svg")
    );
    let dark = String::from_utf8(dark).unwrap();
    assert!(dark.contains("#0f172a") && !dark.contains("#f8fafc"));
    assert!(run(root, &["check-dir", "."]).status.success());

    // The single-output entry points at render-pair instead of writing.
    let single = run(root, &["comparison-pair.toml", "out.svg"]);
    assert_eq!(single.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&single.stderr).contains("use render-pair"));
    assert!(!root.join("out.svg").exists());

    fs::write(root.join("comparison-pair-dark.svg"), "stale").unwrap();
    let stale = run(root, &["check-dir", "."]);
    assert_eq!(stale.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&stale.stderr).contains("evidence_figure_stale"));
}

#[test]
fn light_dark_pairs_cover_the_other_figure_kinds_but_not_layout() {
    let directory = repo();
    let root = directory.path();
    let theme = "\n[theme]\nmode = \"light-dark\"\n";
    for (stem, input) in [
        (
            "no-aa",
            include_str!("fixtures/evidence-figure/comparison-no-aa.toml"),
        ),
        ("match", include_str!("fixtures/evidence-figure/match.toml")),
    ] {
        fs::write(root.join(format!("{stem}.toml")), format!("{input}{theme}")).unwrap();
        let result = run(root, &["render-pair", &format!("{stem}.toml")]);
        assert!(result.status.success(), "{stem}: {result:?}");
        let dark = fs::read_to_string(root.join(format!("{stem}-dark.svg"))).unwrap();
        assert!(dark.contains("#0f172a"), "{stem}");
    }
    fs::write(root.join("layout.toml"), format!("{LAYOUT}{theme}")).unwrap();
    let result = run(root, &["render-pair", "layout.toml"]);
    assert_eq!(result.status.code(), Some(1));
    let error = String::from_utf8_lossy(&result.stderr);
    assert!(
        error.contains("evidence_figure_invalid_input")
            && error.contains("not available for layout"),
        "{error}"
    );
    assert!(!root.join("layout-light.svg").exists());
}

// The breakdown figures, fixed byte for byte in both themes and both locales.
const BREAKDOWN_GOLDENS: [(&str, &str, &[u8], &[u8]); 2] = [
    (
        "breakdown",
        include_str!("fixtures/evidence-figure/breakdown.toml"),
        include_bytes!("fixtures/evidence-figure/breakdown-light.svg"),
        include_bytes!("fixtures/evidence-figure/breakdown-dark.svg"),
    ),
    (
        "breakdown-en",
        include_str!("fixtures/evidence-figure/breakdown-en.toml"),
        include_bytes!("fixtures/evidence-figure/breakdown-en-light.svg"),
        include_bytes!("fixtures/evidence-figure/breakdown-en-dark.svg"),
    ),
];

#[test]
fn breakdown_renders_a_light_and_dark_pair_in_both_locales_and_checks_the_bytes() {
    let directory = repo();
    let root = directory.path();
    for (stem, toml, light, dark) in BREAKDOWN_GOLDENS {
        let input = format!("{stem}.toml");
        fs::write(root.join(&input), toml).unwrap();
        let result = run(root, &["render-pair", &input]);
        assert!(result.status.success(), "{stem}: {result:?}");
        assert_eq!(
            fs::read(root.join(format!("{stem}-light.svg"))).unwrap(),
            light,
            "{stem}"
        );
        assert_eq!(
            fs::read(root.join(format!("{stem}-dark.svg"))).unwrap(),
            dark,
            "{stem}"
        );
    }
    assert!(run(root, &["check-dir", "."]).status.success());

    let ja = fs::read_to_string(root.join("breakdown-light.svg")).unwrap();
    // A category with no items still appears in text, and every row shows its total.
    for label in [
        "深くなった 23",
        "同じ 9",
        "浅くなった 0",
        "計 32 局面",
        "件数の出典：docs/experiments/records.md:12-20",
    ] {
        assert!(ja.contains(label), "missing {label}");
    }
    let en = fs::read_to_string(root.join("breakdown-en-light.svg")).unwrap();
    for label in [
        "Shallower 0",
        "Total 32 positions",
        "Counts source: docs/experiments/records.md:22-30",
    ] {
        assert!(en.contains(label), "missing {label}");
    }
    assert!(!en.chars().any(is_japanese));
    let dark = fs::read_to_string(root.join("breakdown-dark.svg")).unwrap();
    assert!(dark.contains("#0f172a") && !dark.contains("#f8fafc"));
}

const BREAKDOWN: &str = r#"
kind = "breakdown"
title = "Test results"
subtitle = "Two suites"
unit = "tests"
categories = [
  { name = "Pass", role = "better" },
  { name = "Skip", role = "neutral" },
  { name = "Fail", role = "worse" },
]

[[rows]]
label = "Unit"
counts = [30, 2, 0]
note = "All failures fixed"
source = "r.md:1"

[[rows]]
label = "Integration"
counts = [8, 0, 8]
note = "Network fixture flaky"
source = "r.md:2"
"#;

#[test]
fn breakdown_scales_rows_to_the_largest_total_and_shows_each_total() {
    let directory = repo();
    let root = directory.path();
    fs::write(root.join("f.toml"), BREAKDOWN).unwrap();
    let result = run(root, &["f.toml", "f.svg"]);
    assert!(result.status.success(), "{result:?}");
    let svg = fs::read_to_string(root.join("f.svg")).unwrap();
    assert!(
        svg.contains("計 32 tests") && svg.contains("計 16 tests"),
        "{svg}"
    );
    // 8 of the largest total 32 is a quarter of the 656 px track.
    assert!(svg.contains(r#"width="164.00""#), "{svg}");
    // The zero category takes no width, so the last segment of the shorter row
    // starts right after the first and ends at 360 px, leaving the track empty.
    assert!(svg.contains(r#"<rect x="196.00" y="#), "{svg}");
    assert!(svg.contains(r#"<path d="M196.00 "#), "{svg}");
    assert!(svg.contains("Skip 0"), "{svg}");
}

#[test]
fn breakdown_rejects_invalid_categories_and_counts_without_writing() {
    let directory = repo();
    let root = directory.path();
    fs::write(root.join("f.svg"), "existing output").unwrap();
    let four = "  { name = \"Pass\", role = \"better\" },\n  { name = \"Skip\", role = \"neutral\" },\n  { name = \"Fail\", role = \"worse\" },\n";
    for (input, needle) in [
        (
            BREAKDOWN.replace(four, "  { name = \"Pass\", role = \"better\" },\n"),
            "categories",
        ),
        (
            BREAKDOWN.replace(
                four,
                &format!("{four}  {{ name = \"Flaky\", role = \"unchanged\" }},\n  {{ name = \"Other\", role = \"accent\" }},\n"),
            ),
            "categories",
        ),
        (BREAKDOWN.replace("role = \"worse\"", "role = \"red\""), "role"),
        (BREAKDOWN.replace("role = \"worse\"", "role = \"better\""), "role"),
        (BREAKDOWN.replace("[30, 2, 0]", "[30, 2]"), "counts"),
        (BREAKDOWN.replace("[30, 2, 0]", "[30, -2, 0]"), "counts"),
        (BREAKDOWN.replace("[30, 2, 0]", "[30, 2.0, 0]"), "counts"),
        (BREAKDOWN.replace("[30, 2, 0]", "[0, 0, 0]"), "total"),
        (BREAKDOWN.replace("source = \"r.md:1\"", "source = \"r.md\""), "source"),
        (BREAKDOWN.replace("note = \"All failures fixed\"\n", ""), "note"),
        (BREAKDOWN.replace("unit = \"tests\"", "unit = \"tests\"\nsummary = \"x\""), "summary"),
        (
            BREAKDOWN.replace("source = \"r.md:1\"", "source = \"r.md:1\"\ncolor = \"#000000\""),
            "color",
        ),
    ] {
        fs::write(root.join("f.toml"), &input).unwrap();
        let result = run(root, &["f.toml", "f.svg"]);
        assert_eq!(result.status.code(), Some(1), "{needle}: {input}");
        let error = String::from_utf8_lossy(&result.stderr);
        assert!(
            error.contains("evidence_figure_invalid_input") && error.contains(needle),
            "{needle}: {error}"
        );
        assert_eq!(fs::read(root.join("f.svg")).unwrap(), b"existing output");
    }
}
