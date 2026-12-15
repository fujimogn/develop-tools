//! Local, best-effort observations. The caller-owned event channel lives in events.rs.
use super::state::{self, AccountSource, FilesystemHooks, State, StateLayout};
use serde_json::{Value, json};
use std::ffi::OsString;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub(super) fn entry(args: &[OsString]) -> Value {
    let command = Path::new(&args[0])
        .file_name()
        .and_then(|name| name.to_str());
    let first = args.get(1).and_then(|arg| arg.to_str());
    let second = args.get(2).and_then(|arg| arg.to_str());
    let command = match (command, first, second) {
        (Some("_verify-body"), Some("--heavy"), _) => "bin/_verify-body --heavy",
        (Some("_verify-body"), _, _) => "bin/_verify-body",
        (Some("full-test.sh"), _, _) => "full-test.sh",
        (Some("cargo"), Some("nextest"), Some("run")) => "cargo nextest run",
        (Some("cargo"), Some("test"), _) => "cargo test",
        (Some("cargo"), Some("build"), _) => "cargo build",
        (Some("cargo"), Some("check"), _) => "cargo check",
        (Some("cargo"), Some("clippy"), _) => "cargo clippy",
        (Some("cargo"), _, _) => "cargo",
        (Some("bun"), Some("test"), _) => "bun test",
        (Some("bun"), Some("run"), Some("verify")) => "bun run verify",
        (Some("bun"), Some("run"), Some("test")) => "bun run test",
        (Some("bun"), Some("run"), _) => "bun run",
        (Some("bun"), _, _) => "bun",
        (Some("bash"), _, _) => "bash",
        (Some("sh"), _, _) => "sh",
        _ => "other",
    };
    let run_id = format!("{:x}-{:x}", std::process::id(), epoch().as_nanos());
    json!({"repo": repo_name(), "command": command, "runId": run_id})
}

fn repo_name() -> Option<String> {
    let cwd = std::env::current_dir().ok()?;
    let output = crate::git(&cwd)
        .args(["rev-parse", "--path-format=absolute", "--git-common-dir"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let directory = Path::new(std::str::from_utf8(output.stdout.strip_suffix(b"\n")?).ok()?);
    if !directory.is_absolute() || directory.file_name()? != ".git" {
        return None;
    }
    let name = directory.parent()?.file_name()?.to_str()?;
    (name.len() <= 80
        && name.as_bytes().first()?.is_ascii_alphanumeric()
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte)))
    .then(|| name.to_owned())
}

pub(super) fn acquired(state: &mut State, entry: &Value, wait: Duration, load1: Option<f64>) {
    append(
        state,
        entry,
        json!({
            "event": "acquired", "lockWaitMs": wait.as_millis(), "load1": load1,
        }),
    );
}

pub(super) fn completed(
    source: &impl AccountSource,
    hooks: &impl FilesystemHooks,
    entry: &Value,
    event: &Value,
    reused: bool,
) {
    if entry.is_null() {
        return;
    }
    let context = event["context"].as_str().unwrap_or_default();
    let prepared = match context {
        "host" | "write-denial-fallback" => state::prepare(source, &StateLayout::default(), hooks),
        "headless-sandbox" => state::prepare_headless(source, hooks),
        _ => return,
    };
    match prepared {
        Ok(mut state) if state.scope().context() == context => append(
            &mut state,
            entry,
            json!({
                "event": "completed", "context": context, "checkMs": event["checkMs"],
                "result": event["result"], "isolated": event["isolated"], "reused": reused,
            }),
        ),
        Ok(_) => eprintln!("heavy-check wait record: state scope changed before completion"),
        Err(error) => eprintln!("heavy-check wait record: {error}"),
    }
}

fn append(state: &mut State, entry: &Value, mut event: Value) {
    event["timestampEpochMs"] = json!(epoch().as_millis());
    for key in ["repo", "command", "runId"] {
        event[key] = entry[key].clone();
    }
    if let Err(error) = state.append_wait_log(format!("{event}\n").as_bytes()) {
        eprintln!("heavy-check wait record: {error}");
    }
}

fn epoch() -> Duration {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
}
