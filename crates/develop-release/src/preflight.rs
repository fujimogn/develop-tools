//! `release check`。統合先の HEAD を GitHub の workflow と、宣言があれば mini で検査する。
//!
//! 同じ SHA・branch・workflow の最新 run が実行中か成功なら、その ID に固定して待つ。
//! 新しく dispatch する場合は、直前に記録した ID に無い最初の 1 本を待つ。
//! `release.versionFiles` は読まない。版を持たない repo でも使える。
//!
//! [`verify_platforms`] は `release <bump>` が版を書く前に呼ぶ照合。dispatch せず、HEAD の最新の
//! dispatch の run で、宣言した各 OS の job が success かだけを読む。

use crate::ci_runs::{self, ListError, RunFilter, WaitError};
use crate::push::git_stdout;
use crate::version_files::VersionFiles;
use develop_tools_core::cli_help::Help;
use develop_tools_core::develop_tools_manifest::{
    self, Declaration, MacosPreflight, NotesMode, Platform,
};
use island_llm::settings::{self, SettingsError};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

mod mini_macos;
mod platform_check;
pub use platform_check::platform_check_cli;

const DISPATCH_EVENT: &str = "workflow_dispatch";

#[derive(Debug)]
pub struct CheckError {
    code: i32,
    message: String,
}

impl CheckError {
    pub fn exit_code(&self) -> i32 {
        self.code
    }

    pub fn invalid(message: impl Into<String>) -> Self {
        Self {
            code: 2,
            message: message.into(),
        }
    }

    fn unavailable(message: impl Into<String>) -> Self {
        Self {
            code: 75,
            message: message.into(),
        }
    }
}

impl From<String> for CheckError {
    fn from(message: String) -> Self {
        Self { code: 1, message }
    }
}

impl std::fmt::Display for CheckError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

pub fn check_cli(args: &[String]) -> Result<(), CheckError> {
    match args.first().map(String::as_str) {
        None => {}
        Some("--help" | "-h") => {
            print!("{}", check_help());
            return Ok(());
        }
        Some(other) => return Err(CheckError::invalid(format!("不明な引数です: {other}"))),
    }
    let root = crate::current_repo_root()?
        .ok_or_else(|| CheckError::invalid("Git repo の外では release check を実行できません"))?;
    let started = std::time::Instant::now();
    run_check(&root, || started.elapsed(), ci_runs::cli_poll_sleep)
}

/// 既存の library 呼出側には、失敗の本文を返す。
pub fn run_release_check<N, S>(root: &Path, now: N, sleep: S) -> Result<(), String>
where
    N: FnMut() -> Duration,
    S: FnMut(Duration),
{
    run_check(root, now, sleep).map_err(|err| err.to_string())
}

/// 待ち時間は `release push` と同じ [`ci_runs::CI_WAIT`] だけを見る。
fn run_check<N, S>(root: &Path, mut now: N, mut sleep: S) -> Result<(), CheckError>
where
    N: FnMut() -> Duration,
    S: FnMut(Duration),
{
    let integration = integration_branch(root).map_err(CheckError::invalid)?;
    let spec = format!("refs/heads/{integration}");
    let head = git_stdout(root, &["rev-parse", &spec])?;
    let declaration = VersionFiles::declaration_at(root, &head).map_err(CheckError::invalid)?;
    let declared_integration = declaration
        .integration_branch
        .as_deref()
        .unwrap_or(develop_tools_core::RELEASE_BRANCH);
    if declared_integration != integration {
        return Err(CheckError::invalid(format!(
            "完全 SHA {head} の統合先 {declared_integration} が作業ツリーの統合先 {integration} と一致しません"
        )));
    }
    let workflow = preflight_workflow(&declaration).map_err(CheckError::invalid)?;
    report_llm_settings(&declaration);
    let remote = remote_head(root, &spec)?;
    if remote != head {
        let remote = if remote.is_empty() { "無し" } else { &remote };
        return Err(CheckError::invalid(format!(
            "{integration} の HEAD {head} が origin に届いていません（origin {remote}）。先に push してください"
        )));
    }
    let mini = declaration
        .macos_preflight
        .uses_mini()
        .then(|| {
            mini_macos::Check::begin(
                root,
                &integration,
                &head,
                &declaration.platform_check,
                mini_macos::TrialKind::Release,
                None,
            )
        })
        .transpose()?;
    let platforms = github_platforms(&declaration);
    if platforms.is_empty()
        && let Some(check) = mini
    {
        return check.run(None, None)?.into_release();
    }
    ensure_gh(root)?;

    let none = BTreeSet::new();
    // 統合先の branch で絞る。main に同じ SHA の dispatch があっても自分の run と取り違えない。
    let before = RunFilter {
        sha: &head,
        event: DISPATCH_EVENT,
        workflow: Some(&workflow),
        branch: Some(&integration),
        exclude: &none,
    };
    let existing = ci_runs::list_runs(root, &before).map_err(cannot_read)?;
    let reuse = latest_run(&existing)
        .filter(|run| run.status != "completed" || run.conclusion.as_deref() == Some("success"));
    if let Some(run) = reuse {
        println!(
            "✓ {workflow} の既存 run #{} を再利用します",
            run.database_id
        );
    } else {
        let current = remote_head(root, &spec)?;
        if current != head {
            return Err(CheckError::invalid(format!(
                "dispatch の前に origin の {integration} が {head} から {current} へ動いたため、dispatch しません。release check をやり直してください"
            )));
        }
        ci_runs::gh(root, &["workflow", "run", &workflow, "--ref", &integration])
            .map_err(|err| format!("{workflow} を dispatch できません: {}", err.message))?;
        // --ref は起動時点の branch を指すため、移動したら待つ前に停止する。
        let moved = remote_head(root, &spec)?;
        if moved != head {
            return Err(CheckError::invalid(format!(
                "dispatch の前後で origin の {integration} が {head} から {moved} へ動いたため、dispatch した run が {head} を見たか分かりません。release check をやり直してください"
            )));
        }
        println!("✓ {workflow} を {integration}（{head}）で dispatch しました");
    }

    let reused_id = reuse.map(|run| run.database_id);
    let recorded = existing
        .iter()
        .map(|run| run.database_id)
        .filter(|id| Some(*id) != reused_id)
        .collect();
    let after = RunFilter {
        exclude: &recorded,
        ..before
    };
    let mut expected_id = reused_id;
    let wait = ci_runs::wait_for_runs_until(
        root,
        &after,
        &mut now,
        &mut sleep,
        |runs| {
            if runs.len() > 1 {
                return Err(ambiguous_runs(&workflow, runs));
            }
            if let [run] = runs {
                let expected = expected_id.get_or_insert(run.database_id);
                if run.database_id != *expected {
                    return Err(format!(
                        "{workflow} の待つ run を特定できません: 選んだ #{expected} の代わりに #{} が現れました",
                        run.database_id
                    ));
                }
            }
            Ok(())
        },
        |run| {
            if !declaration.macos_preflight.uses_mini() {
                return Ok(!ci_runs::is_pending(run));
            }
            if run.status == "completed" {
                return Ok(true);
            }
            let jobs = ci_runs::view_jobs(root, run.database_id)?;
            Ok(platforms.iter().all(|&platform| {
                let matched = matching_jobs(platform, &jobs);
                !matched.is_empty() && matched.iter().all(|job| job.status == "completed")
            }))
        },
    );
    let runs = match wait {
        Ok(runs) => runs,
        Err(WaitError::Timeout { saw_run, pending }) => {
            return Err(ci_runs::out_of_time(saw_run, &pending).into());
        }
        Err(WaitError::List(err)) => return Err(cannot_read(err).into()),
        Err(WaitError::Selection(err)) => return Err(err.into()),
    };
    let [run] = runs.as_slice() else {
        return Err(ambiguous_runs(&workflow, &runs).into());
    };
    if reused_id.is_some() {
        let current = remote_head(root, &spec)?;
        if current != head {
            return Err(CheckError::invalid(format!(
                "run を再利用している間に origin の {integration} が {head} から {current} へ動きました。release check をやり直してください"
            )));
        }
    }
    let jobs = ci_runs::view_jobs(root, run.database_id).map_err(cannot_read)?;
    for job in &jobs {
        println!(
            "  {} {}",
            job.conclusion.as_deref().unwrap_or(&job.status),
            job.name
        );
    }
    if let Some(check) = mini {
        verify_jobs(run, &head, &workflow, &platforms, &jobs)?;
        return check.run(Some(run.database_id), None)?.into_release();
    }
    ci_runs::decide(std::slice::from_ref(run))?;
    println!(
        "✓ {} #{} が成功しました {}",
        run.name, run.database_id, run.url
    );
    Ok(())
}

fn latest_run(runs: &[ci_runs::Run]) -> Option<&ci_runs::Run> {
    // run の ID は作成順に増える。版上げと再開は同じ ID を基準にする。
    runs.iter().max_by_key(|run| run.database_id)
}

fn ambiguous_runs(workflow: &str, runs: &[ci_runs::Run]) -> String {
    let ids: Vec<String> = runs
        .iter()
        .map(|run| format!("#{}", run.database_id))
        .collect();
    format!(
        "{workflow} の対象 run が複数あり、待つ run を特定できません: {}",
        ids.join(" ")
    )
}

/// `release.notes` の `mode` が `ai` の repo で、環境側の設定と各欄の有無を出す（design §2.1）。
/// 欠けていても `release` は fallback で出せるので、止めずに報告だけする。
fn report_llm_settings(declaration: &Declaration) {
    if !declaration
        .release_notes
        .as_ref()
        .is_some_and(|notes| matches!(notes.mode, NotesMode::Ai { .. }))
    {
        return;
    }
    let Some(home) = std::env::var_os("HOME") else {
        println!("release.notes の環境側の設定: HOME が無いので確かめられません");
        return;
    };
    let path = settings::default_path(&PathBuf::from(home));
    let mark = |present: bool| if present { "有り" } else { "無し" };
    let complete = match settings::presence(&path) {
        Ok(presence) => {
            println!("release.notes の環境側の設定 {}:", path.display());
            for (field, present) in [
                ("anthropic_api_key_ref", presence.key_ref),
                ("forbidden_terms", presence.forbidden_terms),
                ("internal_names", presence.internal_names),
                ("usage_ledger", presence.usage_ledger),
            ] {
                println!("  {field}: {}", mark(present));
            }
            presence.key_ref
                && presence.forbidden_terms
                && presence.internal_names
                && presence.usage_ledger
        }
        Err(SettingsError::Missing) => {
            println!("release.notes の環境側の設定 {}: 無し", path.display());
            false
        }
        Err(_) => {
            println!(
                "release.notes の環境側の設定 {}: 読めません（JSON が不正か、usage_ledger が絶対 path でない）",
                path.display()
            );
            false
        }
    };
    if !complete {
        println!(
            "  欠けた欄があると release は fallback の本文になります。環境側の bin/install-tools で書き直してください"
        );
    }
}

/// The guarded SHA remains protected from another mini trial until the bump ends.
pub struct VerifiedMini {
    sha: String,
    _lock: std::fs::File,
}

impl VerifiedMini {
    pub fn sha(&self) -> &str {
        &self.sha
    }
}

/// `release <bump>` が版を書く前の照合。宣言と mini の成功は同じ完全 SHA を基準にする。
pub fn verify_platforms(root: &Path) -> Result<Option<VerifiedMini>, CheckError> {
    let head = git_stdout(root, &["rev-parse", "HEAD"])?;
    let declaration = VersionFiles::declaration_at(root, &head).map_err(CheckError::invalid)?;
    if declaration.platforms.is_empty() {
        return Ok(None);
    }
    let workflow = preflight_workflow(&declaration).map_err(CheckError::invalid)?;
    let integration = declaration
        .integration_branch
        .as_deref()
        .unwrap_or(develop_tools_core::RELEASE_BRANCH);
    let platforms = github_platforms(&declaration);
    let verify_mini = |github_run| {
        mini_macos::verify(
            root,
            integration,
            &head,
            github_run,
            &declaration.platform_check,
            declaration.macos_preflight == MacosPreflight::Mini,
        )
        .map(|lock| {
            Some(VerifiedMini {
                sha: head.clone(),
                _lock: lock,
            })
        })
    };
    if platforms.is_empty() {
        return verify_mini(None);
    }
    ensure_gh(root)?;
    let none = BTreeSet::new();
    let filter = RunFilter {
        sha: &head,
        event: DISPATCH_EVENT,
        workflow: Some(&workflow),
        branch: Some(integration),
        exclude: &none,
    };
    let runs = ci_runs::list_runs(root, &filter).map_err(cannot_read)?;
    let Some(run) = latest_run(&runs) else {
        return Err(CheckError::from(format!(
            "HEAD {head} の {workflow} の dispatch の run がありません。先に release check を実行してください"
        )));
    };
    if !declaration.macos_preflight.uses_mini() && run.status != "completed" {
        return Err(CheckError::from(format!(
            "HEAD {head} の最新の {workflow} の run #{} がまだ {} です。release check の完了を待ってください {}",
            run.database_id, run.status, run.url
        )));
    }
    let jobs = ci_runs::view_jobs(root, run.database_id).map_err(cannot_read)?;
    verify_jobs(run, &head, &workflow, &platforms, &jobs)?;
    if declaration.macos_preflight.uses_mini() {
        return verify_mini(Some(run.database_id));
    }
    Ok(None)
}

fn github_platforms(declaration: &Declaration) -> Vec<Platform> {
    declaration
        .platforms
        .iter()
        .copied()
        .filter(|platform| !declaration.macos_preflight.uses_mini() || *platform != Platform::Macos)
        .collect()
}

fn verify_jobs(
    run: &ci_runs::Run,
    head: &str,
    workflow: &str,
    platforms: &[Platform],
    jobs: &[ci_runs::Job],
) -> Result<(), String> {
    let problems: Vec<String> = platforms
        .iter()
        .filter_map(|&platform| platform_problem(platform, jobs))
        .collect();
    if problems.is_empty() {
        println!(
            "✓ {} #{} で {} の job が成功しています",
            run.name,
            run.database_id,
            platforms
                .iter()
                .map(|platform| platform.as_str())
                .collect::<Vec<_>>()
                .join(" / ")
        );
        return Ok(());
    }
    Err(format!(
        "HEAD {head} の {workflow} の run #{} で確かめられない OS があります。直してから release check を実行してください\n{}",
        run.database_id,
        problems.join("\n")
    ))
}

/// OS の job は `platform (<os>)` そのものか、呼び元の job 名を前に付けた ` / platform (<os>)` で当てる。
fn matching_jobs(platform: Platform, jobs: &[ci_runs::Job]) -> Vec<&ci_runs::Job> {
    let bare = format!("platform ({})", platform.as_str());
    let nested = format!(" / {bare}");
    jobs.iter()
        .filter(|job| job.name == bare || job.name.ends_with(&nested))
        .collect()
}

fn platform_problem(platform: Platform, jobs: &[ci_runs::Job]) -> Option<String> {
    let bare = format!("platform ({})", platform.as_str());
    match matching_jobs(platform, jobs).as_slice() {
        [] => Some(format!("{}: {bare} の job がありません", platform.as_str())),
        [job] if job.status == "completed" && job.conclusion.as_deref() == Some("success") => None,
        [job] => Some(format!(
            "{}: {} が {} です {}",
            platform.as_str(),
            job.name,
            job.conclusion.as_deref().unwrap_or(&job.status),
            job.url
        )),
        matched => Some(format!(
            "{}: {bare} に当たる job が {} 個あり、どれか決められません",
            platform.as_str(),
            matched.len()
        )),
    }
}

pub(crate) fn read_declaration(root: &Path) -> Result<Declaration, String> {
    let path = develop_tools_manifest::locate(root)?.unwrap_or(develop_tools_manifest::PATH);
    let raw = std::fs::read_to_string(root.join(path)).map_err(|err| format!("{path}: {err}"))?;
    let value: serde_json::Value =
        serde_json::from_str(&raw).map_err(|err| format!("{path}: JSON が不正です: {err}"))?;
    develop_tools_manifest::declaration(&value).map_err(|err| format!("{path}: {err}"))
}

fn preflight_workflow(declaration: &Declaration) -> Result<String, String> {
    declaration.preflight_workflow.clone().ok_or_else(|| {
        "版固定 file（.config/develop-tools.json、移行中は旧い .develop-tools.json）に release.preflightWorkflow がありません".to_owned()
    })
}

fn integration_branch(root: &Path) -> Result<String, String> {
    Ok(develop_tools_core::release_integration_branch(root)?
        .unwrap_or_else(|| develop_tools_core::RELEASE_BRANCH.to_owned()))
}

fn remote_head(root: &Path, spec: &str) -> Result<String, String> {
    let listed = git_stdout(root, &["ls-remote", "origin", spec])?;
    Ok(listed.split_whitespace().next().unwrap_or("").to_owned())
}

/// gh が無い・認証できないなら、run を読む前に止める（`release push` と同じ事前確認）。
fn ensure_gh(root: &Path) -> Result<(), String> {
    match ci_runs::gh(root, &["auth", "status"]) {
        Ok(_) => Ok(()),
        Err(err) if err.not_found => Err("gh が無いので run を確かめられません".to_owned()),
        Err(err) => Err(format!(
            "gh の認証ができないので run を確かめられません: {}",
            err.message
        )),
    }
}

fn check_help() -> String {
    let examples = ["release check"];
    Help::new(
        "release check",
        "Check the integration branch HEAD already on origin. Resume a matching GitHub run or dispatch release.preflightWorkflow. When release.macosPreflight is mini or mini-only, run the macOS check on mini.",
        "waits for the required GitHub jobs up to CI_WAIT; waits for the mini command when selected",
        "dispatches the declared GitHub workflow only when no matching run exists or the latest matching run completed without success; for mini creates a temporary remote worktree and stores the result in the common Git directory",
    )
    .exit("0 success; 1 failed check; 2 invalid declaration, SHA or result; 75 mini infrastructure unavailable")
    .examples(&examples)
    .render()
}

fn cannot_read(err: ListError) -> String {
    match err {
        ListError::Gh(err) if err.not_found => "gh が無いので run を確かめられません".to_owned(),
        ListError::Gh(err) => format!("run を確かめられません: {}", err.message),
        ListError::Parse(err) => format!("run を確かめられません: {err}"),
        ListError::LimitReached => "run が上限に達したため、自分の run を特定できません".to_owned(),
    }
}
