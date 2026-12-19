//! Public pre-push entry. Release checking uses the same mini trial implementation.
use super::{CheckError, mini_macos};
use crate::push::git_stdout;
use crate::version_files::VersionFiles;
use develop_tools_core::cli_help::Help;
use develop_tools_core::develop_tools_manifest::Platform;
use serde_json::{Value, json};

pub fn platform_check_cli(args: &[String]) -> Result<(), CheckError> {
    if matches!(args, [help] if matches!(help.as_str(), "--help" | "-h")) {
        print!("{}", Help::new(
            "release platform-check --target macos --sha <full commit SHA> [--host <ssh alias>] [--json]",
            "Run the macOS check for the exact committed candidate in the current Git repository. --host chooses the mac it runs on over ssh (default mini).",
            "reads the declaration in the candidate tree; --json writes one result to stdout",
            "creates a direct trial record in the Git common directory and a temporary mini checkout",
        ).exit("0 passed; 1 check failed; 2 invalid; 3 macOS not declared; 75 infrastructure unavailable").render());
        return Ok(());
    }

    let mut output = json!({
        "repo": null, "sha": null, "target": "macos", "status": "invalid",
        "plan": null, "stages": [], "native": null,
    });
    let result = run(args, &mut output);
    let code = result.as_ref().err().map_or(0, CheckError::exit_code);
    output["status"] = json!(match code {
        0 => "passed",
        1 => "check_failed",
        3 => "not_selected",
        75 => "infra_unavailable",
        _ => "invalid",
    });
    output["reason"] = json!(result.as_ref().err().map(ToString::to_string));
    if args.iter().any(|arg| arg == "--json") {
        println!("{output}");
    } else if result.is_ok() {
        println!("mini macOS: {}", output["sha"].as_str().unwrap_or_default());
    }
    result
}

fn run(args: &[String], output: &mut Value) -> Result<(), CheckError> {
    let (sha, host) = parse(args)?;
    output["sha"] = json!(sha);
    if !mini_macos::valid_sha(sha) {
        return Err(CheckError::invalid(
            "完全な小文字 40 桁の commit SHA が必要です",
        ));
    }
    let root = crate::current_repo_root()
        .map_err(CheckError::invalid)?
        .ok_or_else(|| CheckError::invalid("Git repo の中から実行してください"))?;
    output["repo"] = json!(mini_macos::repo_identity(&root).map_err(CheckError::invalid)?);
    if git_stdout(&root, &["cat-file", "-t", sha]).map_err(CheckError::invalid)? != "commit" {
        return Err(CheckError::invalid("指定した SHA は commit ではありません"));
    }

    let declaration = VersionFiles::optional_declaration_at(&root, sha)
        .map_err(CheckError::invalid)?
        .filter(|declared| declared.platforms.contains(&Platform::Macos))
        .ok_or_else(|| CheckError {
            code: 3,
            message: "候補の宣言に macos はありません".to_owned(),
        })?;
    output["plan"] = json!(declaration.platform_check);
    let integration = declaration
        .integration_branch
        .as_deref()
        .unwrap_or(develop_tools_core::RELEASE_BRANCH);
    let bundle = mini_macos::Bundle::prepare(&root, integration, sha)?;
    mini_macos::Check::begin(
        &root,
        integration,
        sha,
        &declaration.platform_check,
        mini_macos::TrialKind::Direct,
        host,
    )?
    .run(None, bundle.as_ref())?
    .into_direct(output)
}

fn parse(args: &[String]) -> Result<(&str, Option<&str>), CheckError> {
    let mut target = None;
    let mut sha = None;
    let mut host = None;
    let mut json = false;
    let mut argv = args.iter().map(String::as_str);
    while let Some(arg) = argv.next() {
        match arg {
            "--target" if target.is_none() => {
                target = Some(
                    argv.next()
                        .ok_or_else(|| CheckError::invalid("--target に値が必要です"))?,
                );
            }
            "--sha" if sha.is_none() => {
                sha = Some(
                    argv.next()
                        .ok_or_else(|| CheckError::invalid("--sha に値が必要です"))?,
                );
            }
            "--host" if host.is_none() => {
                let value = argv
                    .next()
                    .ok_or_else(|| CheckError::invalid("--host に値が必要です"))?;
                if !mini_macos::valid_host(value) {
                    return Err(CheckError::invalid(format!(
                        "--host は ssh の接続先の名前が必要です: {value:?}"
                    )));
                }
                host = Some(value);
            }
            "--json" if !json => json = true,
            _ => {
                return Err(CheckError::invalid(format!(
                    "不明または重複した引数: {arg}"
                )));
            }
        }
    }
    if target != Some("macos") {
        return Err(CheckError::invalid("--target macos が必要です"));
    }
    let sha = sha.ok_or_else(|| CheckError::invalid("--sha が必要です"))?;
    Ok((sha, host))
}
