use super::CheckError;
use crate::push::git_stdout;
use develop_tools_core::develop_tools_manifest::PlatformCheck;
use develop_tools_core::heavy_check::{Clock, MonotonicClock};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

mod bundle;
mod direct;
pub(super) use bundle::Bundle;

const SCRIPT: &str = include_str!("mini-macos.sh");
fn script() -> String {
    let resolver = develop_tools_core::bun_version::fallback_command();
    SCRIPT.replace(
        "__BUN_VERSION_RESOLVER__",
        &format!("'{}'", resolver.replace('\'', "'\\''")),
    )
}

#[cfg(test)]
mod bun_tests;
/// The ssh destination when the caller does not choose one.
const DEFAULT_HOST: &str = "mini";
const TARGET: &str = "aarch64-apple-darwin";
const MINI_STARTED: &[u8] = b"develop-mini-slot-acquired-v1\n";
const MINI_SLOT_WAIT: Duration = Duration::from_secs(2 * 60 * 60);
const MINI_CHECK_BUDGET: Duration = Duration::from_secs(75 * 60);
const SSH_POLL_INTERVAL: Duration = Duration::from_millis(100);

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
    arch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cpu: Option<String>,
    cargo_flags: CargoFlags,
    stages: Vec<Stage>,
}

#[derive(Deserialize)]
struct HostFailure {
    repo: String,
    sha: String,
    infra: HostFailureKind,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum HostFailureKind {
    ScratchIo,
    HostToolchain,
}

impl HostFailureKind {
    fn message(&self) -> &'static str {
        match self {
            Self::ScratchIo => "mini: 検査用の一時領域に結果を書けません",
            Self::HostToolchain => "mini: ホストの既定 Rust toolchain を起動できません",
        }
    }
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
    attempt_id: Option<u64>,
    plan: Option<PlatformCheck>,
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
    TimedOut,
    Invalid,
    Unavailable,
    Success,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum TrialKind {
    Release,
    Direct,
}

pub(super) struct Check {
    file: PathBuf,
    _held_lock: Option<File>,
    host: Option<String>,
    record: Record,
    kind: TrialKind,
}

pub(super) struct Completed {
    file: PathBuf,
    record: Record,
    outcome: Result<(), CheckError>,
}

impl Completed {
    pub(super) fn into_release(self) -> Result<(), CheckError> {
        println!("mini macOS: {}", self.file.display());
        self.outcome
    }

    pub(super) fn into_direct(self, output: &mut serde_json::Value) -> Result<(), CheckError> {
        output["attemptId"] = serde_json::json!(self.record.attempt_id);
        output["seconds"] = serde_json::json!(self.record.seconds);
        if let Some(result) = self
            .record
            .result
            .as_ref()
            .filter(|_| matches!(self.record.state, State::Success | State::Failed))
        {
            output["stages"] = serde_json::json!(result.stages);
            output["native"] = serde_json::json!({
                "os": result.os, "arch": result.arch, "target": result.target,
                "cargoFlags": result.cargo_flags,
            });
        }
        self.outcome
    }
}

impl Check {
    pub(super) fn begin(
        root: &Path,
        integration: &str,
        sha: &str,
        plan: &PlatformCheck,
        kind: TrialKind,
        host: Option<&str>,
    ) -> Result<Self, CheckError> {
        let (mut directory, repo) = location(root, sha).map_err(CheckError::invalid)?;
        if kind == TrialKind::Direct {
            directory.set_file_name("direct");
        }
        let lock = release_lock(&directory)?;
        let mut latest = latest_attempt(&directory)?.unwrap_or_default();
        if kind == TrialKind::Direct {
            let retired = direct::last_removed_id(&directory).map_err(|error| {
                CheckError::invalid(format!("mini: 直接試行の ID を読めません: {error}"))
            })?;
            latest = latest.max(retired);
        }
        let attempt_id = latest
            .checked_add(1)
            .ok_or_else(|| CheckError::invalid("mini: 試行 ID の上限に達しました"))?;
        let mut check = Self {
            file: directory.join(format!("{attempt_id}.json")),
            _held_lock: Some(lock),
            host: host.map(str::to_owned),
            kind,
            record: Record {
                repo,
                sha: sha.into(),
                integration: integration.into(),
                github_run: None,
                attempt_id: Some(attempt_id),
                plan: Some(plan.clone()),
                runner: host.unwrap_or(DEFAULT_HOST).into(),
                state: State::Pending,
                ssh_exit: None,
                seconds: 0,
                result: None,
            },
        };
        check.write()?;
        if kind == TrialKind::Direct {
            check._held_lock = None;
            let archive = directory
                .parent()
                .and_then(Path::parent)
                .expect("trial archive");
            if let Err(error) = direct::sweep(archive, &check.record.repo) {
                eprintln!("mini: 直接試行の回収に失敗しました: {error}");
            }
        }
        Ok(check)
    }

    fn write(&self) -> Result<(), CheckError> {
        let invalid = |error: &dyn std::fmt::Display| {
            CheckError::invalid(format!(
                "mini: 試行の記録を書けません {}: {error}",
                self.file.display()
            ))
        };
        write_json(&self.file, &self.record).map_err(|error| invalid(&error))
    }

    pub(super) fn run(
        mut self,
        github_run: Option<u64>,
        bundle: Option<&Bundle>,
    ) -> Result<Completed, CheckError> {
        let start = Instant::now();
        let host = match MiniHost::read(self.host.as_deref()) {
            Ok(host) => host,
            Err(error) => {
                self.record.state = State::Invalid;
                self.write()?;
                return Err(error);
            }
        };
        self.record.runner.clone_from(&host.ssh_alias);
        let output = execute(&host, &self.record.repo, &self.record.sha, bundle);
        self.record.github_run = github_run;
        self.record.seconds = start.elapsed().as_secs();
        let failure = match output {
            Ok(output) => {
                let exit = output.status.code();
                self.record.ssh_exit = exit;
                self.record.result = serde_json::from_slice(&output.stdout).ok();
                let plan = self.record.plan.as_ref().expect("new trial has a plan");
                let result = self.record.result.as_ref().filter(|result| {
                    self.kind != TrialKind::Direct || result.arch.as_deref() == Some("arm64")
                });
                if exit == Some(0)
                    && result.is_some_and(|result| result.matches(&self.record, plan, false))
                {
                    self.record.state = State::Success;
                    Ok(())
                } else if matches!(exit, None | Some(1 | 74 | 75 | 255))
                    && result.is_some_and(|result| result.matches(&self.record, plan, true))
                {
                    self.record.state = State::Failed;
                    Err(CheckError::from("mini: 必須段が失敗しました".to_owned()))
                } else if let Some(host_failure) = (exit == Some(74)
                    && self.record.result.is_none())
                .then(|| serde_json::from_slice::<HostFailure>(&output.stdout).ok())
                .flatten()
                .filter(|failure| {
                    failure.repo == self.record.repo && failure.sha == self.record.sha
                }) {
                    self.record.state = State::Unavailable;
                    Err(CheckError::unavailable(host_failure.infra.message()))
                } else if matches!(exit, None | Some(75 | 126 | 127 | 255))
                    || (exit == Some(74) && output.stdout.is_empty())
                {
                    self.record.state = State::Unavailable;
                    Err(CheckError::unavailable(
                        "mini: SSH 接続または検査枠を利用できません。release check をやり直してください",
                    ))
                } else {
                    self.record.state = State::Invalid;
                    Err(CheckError::invalid(format!(
                        "mini: 同じ候補の検査結果を照合できません (SSH exit {exit:?})"
                    )))
                }
            }
            Err(error) => {
                let (state, error) = failed_ssh(error);
                self.record.state = state;
                Err(error)
            }
        };
        self.write()?;
        Ok(Completed {
            file: self.file,
            record: self.record,
            outcome: failure,
        })
    }
}

fn write_json(path: &Path, value: &impl Serialize) -> std::io::Result<()> {
    let mut file = tempfile::NamedTempFile::new_in(path.parent().expect("record directory"))?;
    serde_json::to_writer_pretty(&mut file, value)?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    Ok(())
}

fn release_lock(directory: &Path) -> Result<File, CheckError> {
    let unavailable = |error: std::io::Error| {
        CheckError::unavailable(format!(
            "mini: 同じ SHA の Release ロックを取得できません {}: {error}。release check をやり直してください",
            directory.display()
        ))
    };
    fs::create_dir_all(directory).map_err(unavailable)?;
    lock_file(&directory.join("check.lock")).map_err(unavailable)
}

fn lock_file(path: &Path) -> std::io::Result<File> {
    let file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)?;
    try_lock(&file)?;
    Ok(file)
}

#[cfg(unix)]
fn try_lock(file: &File) -> std::io::Result<()> {
    use std::os::fd::AsRawFd;
    // SAFETY: the open File owns this descriptor until the trial or bump ends.
    let result = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if result == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

#[cfg(not(unix))]
fn try_lock(_file: &File) -> std::io::Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "mini Release checks require a Unix caller",
    ))
}

fn latest_attempt(directory: &Path) -> Result<Option<u64>, CheckError> {
    let invalid = |error: std::io::Error| {
        CheckError::invalid(format!(
            "mini: 試行を読めません {}: {error}",
            directory.display()
        ))
    };
    let mut latest = None;
    for entry in fs::read_dir(directory).map_err(invalid)? {
        let entry = entry.map_err(invalid)?;
        let name = entry.file_name();
        if let Some(number) = name.to_str().and_then(|name| name.strip_suffix(".json")) {
            let id = number
                .parse::<u64>()
                .ok()
                .filter(|id| *id > 0 && id.to_string() == number)
                .ok_or_else(|| {
                    CheckError::invalid(format!("mini: 試行 ID が不正です: {number}"))
                })?;
            latest = latest.max(Some(id));
        }
    }
    Ok(latest)
}

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
struct MiniHost {
    ssh_alias: String,
    island_root: Option<String>,
}

impl Default for MiniHost {
    fn default() -> Self {
        Self {
            ssh_alias: DEFAULT_HOST.into(),
            island_root: None,
        }
    }
}

impl MiniHost {
    /// `host` is the caller's `--host`; it replaces only the configured alias.
    fn read(host: Option<&str>) -> Result<Self, CheckError> {
        let path = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .or_else(|| {
                std::env::var_os("HOME")
                    .map(PathBuf::from)
                    .filter(|home| home.is_absolute())
                    .map(|home| home.join(".config"))
            })
            .ok_or_else(|| CheckError::invalid("mini の利用者設定の置き場を特定できません"))?
            .join("develop-tools/mini-platform-check.json");
        let mut config: Self = match fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_err(|error| CheckError::invalid(format!("{}: {error}", path.display())))?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Self::default(),
            Err(error) => return Err(CheckError::invalid(format!("{}: {error}", path.display()))),
        };
        if let Some(host) = host {
            host.clone_into(&mut config.ssh_alias);
        }
        if !valid_host(&config.ssh_alias)
            || config
                .island_root
                .as_deref()
                .is_some_and(|root| !root.starts_with('/') || root.contains(char::is_control))
        {
            return Err(CheckError::invalid(
                "mini の SSH alias または islandRoot が不正です",
            ));
        }
        Ok(config)
    }
}

/// An ssh destination name: no option, path, whitespace, or shell syntax.
pub(super) fn valid_host(host: &str) -> bool {
    !host.is_empty()
        && !host.starts_with('-')
        && host
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

#[derive(Debug)]
enum SshError {
    Io(std::io::Error),
    Deadline,
    SlotWaitDeadline,
}

impl From<std::io::Error> for SshError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

fn failed_ssh(error: SshError) -> (State, CheckError) {
    match error {
        SshError::Deadline => (
            State::TimedOut,
            CheckError::from(
                "mini: 枠の取得後に候補の検査が期限を超えました。候補の検査をやり直してください"
                    .to_owned(),
            ),
        ),
        SshError::SlotWaitDeadline => (
            State::Unavailable,
            CheckError::unavailable(
                "mini: 検査枠を待つ期限を超えました。release check をやり直してください",
            ),
        ),
        SshError::Io(error) => (
            State::Unavailable,
            CheckError::unavailable(format!("mini: SSH に失敗しました: {error}")),
        ),
    }
}

fn execute(
    host: &MiniHost,
    repo: &str,
    sha: &str,
    bundle: Option<&Bundle>,
) -> Result<std::process::Output, SshError> {
    // SSH uses the remote login shell. The program is quoted as a single argument;
    // the repo identity and object IDs are validated before constructing argv.
    let quote = |text: &str| format!("'{}'", text.replace('\'', "'\\''"));
    // The selected remote payload starts only after run-heavy-check admits it.
    // Use a frame on SSH stdout, before the JSON result. Keep stderr live.
    let started = std::str::from_utf8(MINI_STARTED)
        .expect("ASCII frame")
        .trim_end_matches('\n');
    let script = format!("printf '%s\\n' '{started}' || exit 74\n{}", script());
    let escaped_script = script.replace('\\', "\\\\").replace('\n', "\\n");
    let script = format!("\"$(printf '%b' {})\"", quote(&escaped_script));
    let base = bundle.map_or("-", |bundle| bundle.base.as_str());
    let reference = quote(bundle.map_or("-", |bundle| bundle.reference.as_str()));
    let root = quote(host.island_root.as_deref().unwrap_or("-"));
    let remote = format!(
        "unset GITHUB_ACTIONS; exec run-heavy-check -- /bin/bash -c {script} -- {base} {reference} {} {root} {repo} {sha}",
        bundle::MAX_BYTES
    );
    let stdin = match bundle {
        Some(bundle) => Stdio::from(File::open(&bundle.path)?),
        None => Stdio::null(),
    };
    let stdout = tempfile::NamedTempFile::new()?;
    let mut child = Command::new("ssh")
        .args([
            "-a",
            "-o",
            "BatchMode=yes",
            "-o",
            "ConnectTimeout=10",
            "-o",
            "ServerAliveInterval=15",
            "-o",
            "ServerAliveCountMax=4",
            &host.ssh_alias,
            &remote,
        ])
        .stdin(stdin)
        .stdout(Stdio::from(stdout.reopen()?))
        .stderr(Stdio::inherit())
        .spawn()?;
    collect_ssh_output(&mut child, stdout.into_file(), &MonotonicClock::default())
}

fn collect_ssh_output(
    child: &mut std::process::Child,
    mut stdout: File,
    clock: &dyn Clock,
) -> Result<std::process::Output, SshError> {
    let mut started = false;
    let exit = wait_for_ssh(clock, || {
        let status = child.try_wait()?;
        if status.is_none() && !started {
            started = read_start_frame(&mut stdout)?;
        }
        Ok((status, started))
    });
    let status = match exit {
        Ok(status) => status,
        Err(error) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(error);
        }
    };
    if !read_start_frame(&mut stdout)? {
        stdout.rewind()?;
    }
    let mut bytes = Vec::new();
    stdout.take(1024 * 1024).read_to_end(&mut bytes)?;
    Ok(std::process::Output {
        status,
        stdout: bytes,
        stderr: Vec::new(),
    })
}

fn read_start_frame(stdout: &mut File) -> std::io::Result<bool> {
    stdout.rewind()?;
    let mut frame = [0; MINI_STARTED.len()];
    match stdout.read_exact(&mut frame) {
        Ok(()) => Ok(frame.as_slice() == MINI_STARTED),
        Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => Ok(false),
        Err(error) => Err(error),
    }
}

fn wait_for_ssh(
    clock: &dyn Clock,
    mut poll: impl FnMut() -> std::io::Result<(Option<std::process::ExitStatus>, bool)>,
) -> Result<std::process::ExitStatus, SshError> {
    // Keepalives cannot bound a responsive remote that is still queued.
    let queue_deadline = clock.now() + MINI_SLOT_WAIT;
    let mut check_deadline = None;
    loop {
        let (status, started) = poll()?;
        if let Some(status) = status {
            return Ok(status);
        }
        let now = clock.now();
        if started && check_deadline.is_none() {
            check_deadline = Some(now + MINI_CHECK_BUDGET);
        }
        if let Some(deadline) = check_deadline {
            if now >= deadline {
                return Err(SshError::Deadline);
            }
        } else if now >= queue_deadline {
            return Err(SshError::SlotWaitDeadline);
        }
        clock.sleep(SSH_POLL_INTERVAL);
    }
}

pub(super) fn valid_sha(sha: &str) -> bool {
    sha.len() == 40
        && sha
            .bytes()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
}

pub(super) fn repo_identity(root: &Path) -> Result<String, String> {
    let origin = git_stdout(root, &["config", "--get", "remote.origin.url"])?;
    develop_tools_core::github_repo(&origin)
        .filter(|repo| {
            repo.split_once('/').is_some_and(|(owner, name)| {
                !owner.is_empty()
                    && !name.is_empty()
                    && owner
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
                    && name
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
                    && !matches!(name, "." | "..")
            })
        })
        .ok_or_else(|| "mini preflight には GitHub の origin owner/repo が必要です".to_owned())
}

fn location(root: &Path, sha: &str) -> Result<(PathBuf, String), String> {
    if !valid_sha(sha) {
        return Err("mini preflight には完全な 40 桁の SHA が必要です".into());
    }
    let repo = repo_identity(root)?;
    let common = git_stdout(
        root,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )?;
    Ok((
        Path::new(&common)
            .join("release-mini-macos")
            .join(sha)
            .join("release"),
        repo,
    ))
}

impl ResultFromMini {
    fn matches(&self, record: &Record, plan: &PlatformCheck, failed: bool) -> bool {
        if self.repo != record.repo
            || self.sha != record.sha
            || self.os != "macos"
            || self.target != TARGET
            || self.arch.as_deref().is_some_and(|arch| arch != "arm64")
            || self.cpu.as_deref() != plan.generic_cpu.then_some("generic")
            || !self.cargo_flags.are_empty()
        {
            return false;
        }
        let mut expected = BTreeSet::new();
        if plan.bun {
            expected.insert((".", "bun"));
        }
        if plan.command.is_some() {
            expected.insert((".", "command"));
        } else {
            for workspace in &plan.cargo_workspaces {
                for stage in ["clippy", "build", "nextest", "doc"] {
                    expected.insert((workspace.as_str(), stage));
                }
                if plan.run_ignored.is_some() {
                    expected.insert((workspace.as_str(), "ignored"));
                }
            }
        }
        if plan.setup.is_some() {
            expected.insert((".", "setup"));
        }
        let mut failures = 0;
        for stage in &self.stages {
            if !expected.remove(&(stage.workspace.as_str(), stage.name.as_str())) {
                return false;
            }
            failures += usize::from(stage.exit != 0);
        }
        if failed {
            failures == 1 && self.stages.last().is_some_and(|stage| stage.exit != 0)
        } else {
            failures == 0 && expected.is_empty()
        }
    }
}

pub(super) fn verify(
    root: &Path,
    integration: &str,
    sha: &str,
    github_run: Option<u64>,
    plan: &PlatformCheck,
    legacy_allowed: bool,
) -> Result<File, CheckError> {
    let (directory, repo) = location(root, sha).map_err(CheckError::invalid)?;
    let lock = release_lock(&directory)?;
    let attempt_id = latest_attempt(&directory)?;
    let failure = || {
        CheckError::invalid(format!(
            "HEAD {sha} の mini macOS 成功記録を照合できません。先に release check を実行してください ({})",
            directory.display()
        ))
    };
    let file = match attempt_id {
        Some(id) => directory.join(format!("{id}.json")),
        None if legacy_allowed => {
            let sha_directory = directory.parent().expect("SHA directory");
            let legacy_directory = sha_directory.parent().expect("legacy record directory");
            if legacy_directory.join("check.lock").exists() {
                return Err(failure());
            }
            sha_directory.with_extension("json")
        }
        None => return Err(failure()),
    };
    let raw = fs::read(&file).map_err(|_| failure())?;
    let record: Record = serde_json::from_slice(&raw).map_err(|_| failure())?;
    if record.repo != repo
        || record.sha != sha
        || record.integration != integration
        || record.runner.is_empty()
        || record.attempt_id != attempt_id
        || (attempt_id.is_some() && record.plan.as_ref() != Some(plan))
    {
        return Err(failure());
    }
    if record.state == State::Unavailable {
        return Err(CheckError::unavailable(format!(
            "HEAD {sha} の mini macOS 検査は基盤障害で完了していません。release check をやり直してください"
        )));
    }
    if record.state == State::TimedOut {
        return Err(failed_ssh(SshError::Deadline).1);
    }
    if record.state == State::Failed
        && record
            .result
            .as_ref()
            .is_some_and(|result| result.matches(&record, plan, true))
    {
        return Err(CheckError::from(format!(
            "HEAD {sha} の mini macOS 検査に失敗しました"
        )));
    }
    if record.state != State::Success
        || record.ssh_exit != Some(0)
        || record.github_run != github_run
        || !record
            .result
            .as_ref()
            .is_some_and(|result| result.matches(&record, plan, false))
    {
        return Err(failure());
    }
    println!("✓ mini の macOS 検査が成功しています {}", file.display());
    Ok(lock)
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::cell::Cell;
    use std::io::Write as _;
    use std::os::unix::process::ExitStatusExt;

    struct FakeClock {
        now: Cell<Duration>,
        step: Duration,
    }
    impl Clock for FakeClock {
        fn now(&self) -> Duration {
            self.now.get()
        }

        fn sleep(&self, _: Duration) {
            self.now.set(self.now.get() + self.step);
        }
    }

    fn fake_clock(step: Duration) -> FakeClock {
        FakeClock {
            now: Cell::new(Duration::ZERO),
            step,
        }
    }

    #[test]
    fn waiting_more_than_75_minutes_can_still_succeed_within_the_check_budget() {
        let clock = fake_clock(Duration::from_secs(60));
        let acquired_at = Duration::from_secs(76 * 60);
        let completed_at = acquired_at + Duration::from_secs(70 * 60);
        let status = wait_for_ssh(&clock, || {
            let now = clock.now();
            Ok((
                (now >= completed_at).then(|| std::process::ExitStatus::from_raw(0)),
                now >= acquired_at,
            ))
        })
        .unwrap();
        assert!(status.success());
        assert_eq!(clock.now(), completed_at);
    }

    #[test]
    fn ssh_deadline_reaps_the_child_and_returns_a_candidate_failure() {
        let mut child = Command::new("sleep").arg("60").spawn().unwrap();
        let mut output = tempfile::tempfile().unwrap();
        output.write_all(MINI_STARTED).unwrap();
        let result = collect_ssh_output(&mut child, output, &fake_clock(MINI_CHECK_BUDGET));
        let (state, error) = failed_ssh(result.unwrap_err());
        assert!(matches!(state, State::TimedOut));
        assert_eq!(error.exit_code(), 1);
        assert!(error.to_string().contains("枠の取得後"));
        assert!(child.try_wait().unwrap().is_some());
    }

    #[test]
    fn slot_wait_deadline_reaps_the_child_and_reports_unavailable() {
        let mut child = Command::new("sleep").arg("60").spawn().unwrap();
        let output = tempfile::tempfile().unwrap();
        let result = collect_ssh_output(&mut child, output, &fake_clock(MINI_SLOT_WAIT));
        let (state, error) = failed_ssh(result.unwrap_err());
        assert!(matches!(state, State::Unavailable));
        assert_eq!(error.exit_code(), 75);
        assert!(error.to_string().contains("検査枠を待つ期限"));
        assert!(child.try_wait().unwrap().is_some());
    }

    #[test]
    fn the_start_frame_is_removed_from_the_candidate_result() {
        let stdout = tempfile::NamedTempFile::new().unwrap();
        let mut child = Command::new("/bin/sh")
            .args([
                "-c",
                "printf '%s\\n' 'develop-mini-slot-acquired-v1' '{\"result\":true}'",
            ])
            .stdout(Stdio::from(stdout.reopen().unwrap()))
            .spawn()
            .unwrap();
        let result =
            collect_ssh_output(&mut child, stdout.into_file(), &MonotonicClock::default()).unwrap();
        assert_eq!(result.status.code(), Some(0));
        assert_eq!(result.stdout, b"{\"result\":true}\n");
    }

    #[test]
    fn ssh_io_failure_is_still_unavailable() {
        let (state, error) = failed_ssh(SshError::Io(std::io::Error::new(
            std::io::ErrorKind::ConnectionRefused,
            "SSH connection refused",
        )));
        assert!(matches!(state, State::Unavailable));
        assert_eq!(error.exit_code(), 75);
    }
}
