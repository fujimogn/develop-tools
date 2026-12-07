use develop_tools_core::bun_version::resolve;
use std::{fs, io::ErrorKind, process::ExitCode};

type Diagnostic = (&'static str, String);

fn read(path: &str) -> Result<Option<String>, Diagnostic> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == ErrorKind::NotFound => {
            // 開けない symlink を、宣言ファイル自体の不在として扱わない。
            match fs::symlink_metadata(path) {
                Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
                _ => Err((
                    "bun_version_read_failed",
                    format!("{path} を読めるようにしてください"),
                )),
            }
        }
        Err(_) => Err((
            "bun_version_read_failed",
            format!("{path} を UTF-8 で読めるようにしてください"),
        )),
    }
}

fn main() -> ExitCode {
    let args = std::env::args_os().skip(1).collect::<Vec<_>>();
    if matches!(args.as_slice(), [help] if help == "--help" || help == "-h") {
        println!(
            "Usage: develop-tools bun-version\nDefault: checkout root の Bun 版を出力します。\nWrites: なし。\nExit: 0 成功、1 宣言不正、2 呼び方の誤り。"
        );
        return ExitCode::SUCCESS;
    }
    if !matches!(args.as_slice(), [command] if command == "bun-version") {
        eprintln!("bun_version_usage: develop-tools bun-version");
        return ExitCode::from(2);
    }
    match resolve(read) {
        Ok(version) => {
            println!("{version}");
            ExitCode::SUCCESS
        }
        Err((code, hint)) => {
            eprintln!("{code}: {hint}");
            ExitCode::FAILURE
        }
    }
}
