#[path = "compare-tsrs/child.rs"]
mod child;
#[path = "compare-tsrs/diagnostics.rs"]
mod diagnostics;

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::time::Duration;

use develop_tools_core::cli_help::Help;
use diagnostics::Diagnostic;
use serde_json::{Value, json};

const USAGE: &str = "compare-tsrs --repo-root <path> --cwd <repo-relative-path> --expect <clean|diagnostics> --timeout-ms <ms> --tsc <absolute-binary> <args>... --tsrs <absolute-binary> <args>...";

struct Options {
    root: PathBuf,
    cwd: PathBuf,
    clean: bool,
    timeout: Duration,
    tsc: Vec<OsString>,
    tsrs: Vec<OsString>,
}

fn parse_args(args: &[OsString]) -> Option<Options> {
    let first = args.iter().position(|arg| arg == "--tsc")?;
    let sep = args.iter().position(|arg| arg == "--tsrs")?;
    if sep <= first + 1 || args.len() <= sep + 1 {
        return None;
    }
    let [
        root_flag,
        root,
        cwd_flag,
        cwd,
        expect_flag,
        expect,
        timeout_flag,
        timeout,
    ] = &args[..first]
    else {
        return None;
    };
    if root_flag != "--repo-root"
        || cwd_flag != "--cwd"
        || expect_flag != "--expect"
        || timeout_flag != "--timeout-ms"
    {
        return None;
    }
    let root = Path::new(root).canonicalize().ok()?;
    if Path::new(cwd).is_absolute() {
        return None;
    }
    let cwd = root.join(cwd).canonicalize().ok()?;
    if !root.is_dir() || !cwd.is_dir() || !cwd.starts_with(&root) {
        return None;
    }
    let clean = match expect.to_str()? {
        "clean" => true,
        "diagnostics" => false,
        _ => return None,
    };
    let millis: u64 = timeout.to_str()?.parse().ok()?;
    if !(1..=3_600_000).contains(&millis) {
        return None;
    }
    let tsc = args[first + 1..sep].to_vec();
    let tsrs = args[sep + 1..].to_vec();
    if !Path::new(&tsc[0]).is_absolute() || !Path::new(&tsrs[0]).is_absolute() {
        return None;
    }
    Some(Options {
        root,
        cwd,
        clean,
        timeout: Duration::from_millis(millis),
        tsc,
        tsrs,
    })
}

struct ResultSet {
    exit: Option<i32>,
    signal: Option<i32>,
    reason: Option<&'static str>,
    diagnostics: BTreeSet<Diagnostic>,
}

impl ResultSet {
    fn json(&self) -> Value {
        json!({
            "exit": self.exit,
            "signal": self.signal,
            "reason": self.reason,
            "diagnostics": self.diagnostics.iter().map(Diagnostic::json).collect::<Vec<_>>(),
        })
    }
}

fn evaluate(opts: &Options, argv: &[OsString]) -> ResultSet {
    let mut command = Command::new(&argv[0]);
    command.args(&argv[1..]).current_dir(&opts.cwd);
    let capture = child::capture(command, opts.timeout);
    let mut reason = capture.failure;
    let mut diagnoses = BTreeSet::new();
    if reason.is_none() {
        match diagnostics::parse(&opts.root, &opts.cwd, &capture.stdout, &capture.stderr) {
            Ok(parsed) => {
                diagnoses = parsed;
                reason = if diagnoses.iter().any(Diagnostic::is_setup_failure) {
                    Some("compiler_setup_failed")
                } else {
                    match (opts.clean, capture.exit, diagnoses.is_empty()) {
                        (true, Some(0), true) | (false, Some(1 | 2), false) => None,
                        (false, Some(1 | 2), true) => Some("empty_diagnostics"),
                        (false, Some(0), _) => Some("expected_type_failure"),
                        (true, Some(0), false) => Some("unexpected_diagnostics"),
                        (true, Some(1 | 2), _) => Some("expected_clean_exit"),
                        _ => Some("unexpected_exit"),
                    }
                };
            }
            Err(error) => reason = Some(error),
        }
    }
    ResultSet {
        exit: capture.exit,
        signal: capture.signal,
        reason,
        diagnostics: diagnoses,
    }
}

fn main() -> ExitCode {
    let args = std::env::args_os().skip(1).collect::<Vec<_>>();
    if matches!(args.as_slice(), [arg] if arg == "--help" || arg == "-h") {
        print!("{}", Help::new(
            USAGE,
            "同じ作業ディレクトリで公式 tsc と tsrs の診断を比較する。",
            "呼び出し側が固定 binary・同じ入力と --pretty false を指定する。JSON で診断差と両方の終了状態を返す。",
            "比較器自体はファイルを書かない。コンパイラの生成物・増分キャッシュは呼び出し側で分離する。",
        ).exit("0 = 期待した比較が一致、1 = 検査失敗または診断差、2 = 引数不正").render());
        return ExitCode::SUCCESS;
    }
    let Some(opts) = parse_args(&args) else {
        eprintln!("compare-tsrs: invalid_arguments\nUsage: {USAGE}");
        return ExitCode::from(2);
    };
    let tsc = evaluate(&opts, &opts.tsc);
    let tsrs = evaluate(&opts, &opts.tsrs);
    let missing = tsc
        .diagnostics
        .difference(&tsrs.diagnostics)
        .map(Diagnostic::json)
        .collect::<Vec<_>>();
    let added = tsrs
        .diagnostics
        .difference(&tsc.diagnostics)
        .map(Diagnostic::json)
        .collect::<Vec<_>>();
    let status = if tsc.reason.is_some() || tsrs.reason.is_some() {
        "check_failed"
    } else if !missing.is_empty() || !added.is_empty() {
        "diagnostic_mismatch"
    } else {
        "match"
    };
    println!(
        "{}",
        json!({
            "status": status,
            "tsc": tsc.json(),
            "tsrs": tsrs.json(),
            "missing": missing,
            "added": added,
        })
    );
    if status == "match" {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
