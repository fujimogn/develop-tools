use crate::push::git_stdout;
use develop_tools_core::develop_tools_manifest::PlatformCheck;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;

const SCRIPT: &str = include_str!("mini_macos.sh");
const TARGET: &str = "aarch64-apple-darwin";

#[derive(Debug, Deserialize, Serialize)]
struct Stage {
    workspace: String,
    name: String,
    exit: u8,
    count: u64,
    seconds: u64,
}

#[derive(Debug, Deserialize, Serialize)]
struct ResultFromMini {
    repo: String,
    sha: String,
    os: String,
    target: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    cpu: Option<String>,
    cargo_flags: CargoFlags,
    stages: Vec<Stage>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
struct CargoFlags {
    cargo_encoded_rustflags: String,
    rustflags: String,
    cargo_encoded_rustdocflags: String,
    rustdocflags: String,
}

impl CargoFlags {
    fn are_empty(&self) -> bool {
        self.cargo_encoded_rustflags.is_empty()
            && self.rustflags.is_empty()
            && self.cargo_encoded_rustdocflags.is_empty()
            && self.rustdocflags.is_empty()
    }
}

#[derive(Deserialize, Serialize)]
struct Record {
    repo: String,
    sha: String,
    integration: String,
    github_run: Option<u64>,
    runner: String,
    state: State,
    ssh_exit: Option<i32>,
    seconds: u64,
    result: Option<ResultFromMini>,
}

#[derive(Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum State {
    Pending,
    Failed,
    Success,
}

pub(super) struct Check {
    file: PathBuf,
    lock: PathBuf,
    record: Record,
}

impl Drop for Check {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_file(&self.lock) {
            eprintln!(
                "mini: {} の解放に失敗しました: {error}",
                self.lock.display()
            );
        }
    }
}

impl Check {
    pub(super) fn begin(root: &Path, integration: &str, sha: &str) -> Result<Self, String> {
        let (file, repo) = location(root, sha)?;
        let directory = file.parent().expect("record directory");
        fs::create_dir_all(directory).map_err(|err| err.to_string())?;
        let lock = directory.join("check.lock");
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&lock)
            .map_err(|err| {
                format!(
                    "mini: 検査の記録をロックできません {}: {err}",
                    lock.display()
                )
            })?;
        let check = Self {
            file,
            lock,
            record: Record {
                repo,
                sha: sha.into(),
                integration: integration.into(),
                github_run: None,
                runner: "mini".into(),
                state: State::Pending,
                ssh_exit: None,
                seconds: 0,
                result: None,
            },
        };
        check.write()?;
        Ok(check)
    }

    fn write(&self) -> Result<(), String> {
        let mut file =
            tempfile::NamedTempFile::new_in(self.file.parent().expect("record directory"))
                .map_err(|err| err.to_string())?;
        serde_json::to_writer_pretty(&mut file, &self.record).map_err(|err| err.to_string())?;
        file.as_file().sync_all().map_err(|err| err.to_string())?;
        file.persist(&self.file).map_err(|err| err.to_string())?;
        Ok(())
    }

    pub(super) fn run(
        mut self,
        github_run: Option<u64>,
        plan: &PlatformCheck,
    ) -> Result<(), String> {
        let start = Instant::now();
        let output = execute(&self.record.repo, &self.record.sha);
        self.record.github_run = github_run;
        self.record.seconds = start.elapsed().as_secs();
        self.record.state = State::Failed;
        let failure = match output {
            Ok(output) => {
                self.record.ssh_exit = output.status.code();
                self.record.result = serde_json::from_slice(&output.stdout).ok();
                if output.status.success()
                    && self
                        .record
                        .result
                        .as_ref()
                        .is_some_and(|result| result.matches(&self.record, plan))
                {
                    self.record.state = State::Success;
                    None
                } else {
                    Some("SSH または必須段の結果が失敗・不完全です".to_owned())
                }
            }
            Err(error) => Some(format!("SSH に失敗しました: {error}")),
        };
        self.write()?;
        println!("mini macOS: {}", self.file.display());
        failure.map_or(Ok(()), |failure| Err(format!("mini: {failure}")))
    }
}

fn execute(repo: &str, sha: &str) -> std::io::Result<std::process::Output> {
    // SSH passes remote arguments via the login shell. Only these validated tokens
    // follow the static command. Use mini's regular check admission.
    let remote =
        format!("unset GITHUB_ACTIONS; exec run-heavy-check -- /bin/bash -s -- {repo} {sha}");
    let mut command = Command::new("ssh");
    let mut child = command
        .args([
            "-o",
            "BatchMode=yes",
            "-o",
            "ConnectTimeout=10",
            "-o",
            "ServerAliveInterval=15",
            "-o",
            "ServerAliveCountMax=4",
            "mini",
            &remote,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()?;
    let sent = child
        .stdin
        .take()
        .expect("piped stdin")
        .write_all(SCRIPT.as_bytes());
    let output = child.wait_with_output()?;
    sent?;
    Ok(output)
}

fn location(root: &Path, sha: &str) -> Result<(PathBuf, String), String> {
    if sha.len() != 40 || !sha.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err("mini preflight には完全な 40 桁の SHA が必要です".into());
    }
    let origin = git_stdout(root, &["config", "--get", "remote.origin.url"])?;
    let repo = develop_tools_core::github_repo(&origin)
        .filter(|repo| {
            repo.split_once('/').is_some_and(|(owner, name)| {
                owner
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
                    && name
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
                    && !matches!(name, "." | "..")
            })
        })
        .ok_or("mini preflight には GitHub の origin owner/repo が必要です")?;
    let common = git_stdout(
        root,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )?;
    Ok((
        Path::new(&common)
            .join("release-mini-macos")
            .join(format!("{sha}.json")),
        repo,
    ))
}

impl ResultFromMini {
    fn matches(&self, record: &Record, plan: &PlatformCheck) -> bool {
        if self.repo != record.repo
            || self.sha != record.sha
            || self.os != "macos"
            || self.target != TARGET
            || self.cpu.as_deref() != plan.generic_cpu.then_some("generic")
            || !self.cargo_flags.are_empty()
        {
            return false;
        }
        let mut expected = BTreeSet::new();
        for workspace in &plan.cargo_workspaces {
            for stage in ["clippy", "build", "nextest", "doc"] {
                expected.insert((workspace.as_str(), stage));
            }
            if plan.run_ignored.is_some() {
                expected.insert((workspace.as_str(), "ignored"));
            }
        }
        if plan.setup.is_some() {
            expected.insert((".", "setup"));
        }
        self.stages.iter().all(|stage| {
            stage.exit == 0 && expected.remove(&(stage.workspace.as_str(), stage.name.as_str()))
        }) && expected.is_empty()
    }
}

pub(super) fn verify(
    root: &Path,
    integration: &str,
    sha: &str,
    github_run: Option<u64>,
    plan: &PlatformCheck,
) -> Result<(), String> {
    let (file, repo) = location(root, sha)?;
    let failure = || {
        format!(
            "HEAD {sha} の mini macOS 成功記録を照合できません。先に release check を実行してください ({})",
            file.display()
        )
    };
    if file.with_file_name("check.lock").exists() {
        return Err("mini macOS の検査が進行中です。release check の完了を待ってください".into());
    }
    let raw = fs::read(&file).map_err(|_| failure())?;
    let record: Record = serde_json::from_slice(&raw).map_err(|_| failure())?;
    if record.state != State::Success
        || record.ssh_exit != Some(0)
        || record.repo != repo
        || record.sha != sha
        || record.integration != integration
        || record.runner != "mini"
        || record.github_run != github_run
        || !record
            .result
            .as_ref()
            .is_some_and(|result| result.matches(&record, plan))
    {
        return Err(failure());
    }
    println!("✓ mini の macOS 検査が成功しています {}", file.display());
    Ok(())
}
