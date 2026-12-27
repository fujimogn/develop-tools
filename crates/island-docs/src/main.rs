//! `develop-docs-check` — 共通の docs 検査の入口。

use std::path::PathBuf;
use std::process::ExitCode;

use develop_core::cli_help::Help;
use island_docs::check::{self, Mode};
use island_docs::git::Repo;

const NAME: &str = "develop-docs-check";

fn help() -> String {
    Help::new(
        "develop-docs-check (--tracked | --staged [--index-file <path>] | --range <base> <head>) [--help | --version | --check-local-version]",
        "共通の docs 検査。tracked の Markdown の local link と見出し anchor、repo の scope 表の写し（.config/island-docs-scopes.json か config/island-docs-scopes.json の片方だけ）にある容量上限を検査し、python.allowed に宣言の無い .py を拒みます。",
        "cwd を含む git repo を読みます。同じ Markdown にある明示 anchor（HTML の id または a 要素の name）の重複は、すべての出現行を添えて error にします。規則 path は今の文書の code span と shell の fence に書いた path・bin/ のコマンドを tracked・Cargo の bin target・git の ignore に照合し、前からの欠落は warning、差分が消した path への参照だけを error にします（撤去の説明・否定の行は warning）。撤去の説明・例・他 repo の path を書く行は行末に <!-- path-ok: 理由 --> を付けると照合しません。--tracked は index の全文書、--staged は staged の変更、--range は base..head の変更に関わる問題だけを報告します。--range は head の tree を読み、base が全 0 または手元に無ければ head の第一親との差（root commit は自身の追加分）に絞ります。上限値と repo ごとの行は、検査する snapshot（index または head の tree）にある scope 表の写しだけから決めます。写しは必須で、無ければ exit 2 で止まります。",
        "なし（git の index・commit tree・remote.origin.url を読むだけ）。",
    )
    .exit("0 = エラーなし（--staged の TODO・CHANGELOG の体裁・容量は警告）、1 = エラーあり（常駐文書の決定日・決定者の注記 [resident-annotation] を含む）、2 = 引数・git の読み取りエラー")
    .examples(&[
        "develop-docs-check --tracked",
        "develop-docs-check --staged",
        "develop-docs-check --staged --index-file \"$saved_index_file\"",
        "develop-docs-check --range \"$before\" \"$sha\"",
    ])
    .render()
}

struct Args {
    mode: Mode,
    index_file: Option<PathBuf>,
}

enum Parsed {
    Help,
    Version,
    CheckLocalVersion,
    Run(Args),
}

fn parse(args: impl IntoIterator<Item = String>) -> Result<Parsed, String> {
    let args: Vec<String> = args.into_iter().collect();
    match args.as_slice() {
        [arg] if arg == "--version" => return Ok(Parsed::Version),
        [arg] if arg == "--check-local-version" => return Ok(Parsed::CheckLocalVersion),
        _ => {}
    }
    let mut mode = None;
    let mut index_file = None;
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        let next_mode = match arg.as_str() {
            "-h" | "--help" => return Ok(Parsed::Help),
            "--tracked" => Mode::Tracked,
            "--staged" => Mode::Staged,
            "--range" => {
                let base = args.next().ok_or("--range に base と head が必要です")?;
                let head = args.next().ok_or("--range に base と head が必要です")?;
                Mode::Range { base, head }
            }
            "--index-file" => {
                let path = args
                    .next()
                    .filter(|p| !p.is_empty() && !p.starts_with("--"))
                    .ok_or("--index-file に path が必要です")?;
                index_file = Some(PathBuf::from(path));
                continue;
            }
            other => return Err(format!("不明な引数です: {other}")),
        };
        if mode
            .replace(next_mode.clone())
            .is_some_and(|previous| previous != next_mode)
        {
            return Err("--tracked、--staged、--range は同時に指定できません".to_owned());
        }
    }
    let mode = mode.ok_or("--tracked、--staged、--range のいずれかを指定してください")?;
    if index_file.is_some() && mode != Mode::Staged {
        return Err("--index-file は --staged と一緒に指定してください".to_owned());
    }
    Ok(Parsed::Run(Args { mode, index_file }))
}

fn main() -> ExitCode {
    let args = match parse(std::env::args().skip(1)) {
        Ok(Parsed::Help) => {
            print!("{}", help());
            return ExitCode::SUCCESS;
        }
        Ok(Parsed::Version) => {
            println!("{}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        Ok(Parsed::CheckLocalVersion) => {
            if let Ok(cwd) = std::env::current_dir() {
                // 版の案内は hook を止めない（読めないときも黙る）。置き場が 2 つあるときだけは、
                // 探索する他の読み手と同じく止める。
                match develop_core::develop_tools_manifest::locate(&cwd) {
                    Ok(Some(manifest)) => {
                        if let Some(warning) = develop_core::freshness::pinned_version_warning(
                            &cwd.join(manifest),
                            env!("CARGO_PKG_VERSION"),
                        ) {
                            eprintln!("{warning}");
                        }
                    }
                    Err(error)
                        if error.starts_with(develop_core::develop_tools_manifest::DUPLICATED) =>
                    {
                        eprintln!("{NAME}: {error}");
                        return ExitCode::from(2);
                    }
                    Ok(None) | Err(_) => {}
                }
            }
            return ExitCode::SUCCESS;
        }
        Ok(Parsed::Run(args)) => args,
        Err(message) => {
            eprintln!("{NAME}: {message}");
            eprintln!("{NAME}: 使い方は --help を見てください");
            return ExitCode::from(2);
        }
    };
    let outcome = std::env::current_dir()
        .map_err(|error| format!("cwd を読めません: {error}"))
        .and_then(|cwd| Repo::discover(&cwd, args.index_file.as_deref()))
        .and_then(|repo| check::run(&repo, args.mode));
    match outcome {
        Err(message) => {
            eprintln!("{NAME}: {message}");
            ExitCode::from(2)
        }
        Ok(outcome) => {
            for warning in &outcome.warnings {
                eprintln!("{NAME}: warning: {warning}");
            }
            if outcome.findings.is_empty() {
                println!("{NAME}: OK ({} 文書)", outcome.checked);
                return ExitCode::SUCCESS;
            }
            for finding in &outcome.findings {
                eprintln!("{NAME}: {finding}");
            }
            eprintln!("{NAME}: {} 件の問題があります", outcome.findings.len());
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod version_tests {
    use super::*;

    #[test]
    fn version_and_warning_mode_are_recognized() {
        assert!(matches!(
            parse(["--version".to_owned()]),
            Ok(Parsed::Version)
        ));
        assert!(matches!(
            parse(["--check-local-version".to_owned()]),
            Ok(Parsed::CheckLocalVersion)
        ));
        assert!(matches!(
            parse(["--staged".to_owned(), "--staged".to_owned()]),
            Ok(Parsed::Run(Args {
                mode: Mode::Staged,
                ..
            }))
        ));
    }
}
