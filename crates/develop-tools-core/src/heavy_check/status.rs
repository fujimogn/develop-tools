//! Read-only account snapshot. Locks determine counts; incomplete logs may
//! leave the identity of an active check unknown.
use super::{config::Admission, state};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Event {
    event: String,
    run_id: String,
    timestamp_epoch_ms: u64,
    repo: Option<String>,
    command: Option<String>,
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct Running {
    repo: Option<String>,
    command: Option<String>,
    elapsed_ms: Option<u64>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Status {
    slots: u8,
    running: Vec<Running>,
    waiting: usize,
    head_wait_ms: Option<u64>,
}

fn epoch_ms(time: SystemTime) -> u64 {
    let millis = time
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    u64::try_from(millis).unwrap_or(u64::MAX)
}

fn worker_exists(run_id: &str) -> bool {
    let Some(pid) = run_id
        .split_once('-')
        .and_then(|(pid, _)| i32::from_str_radix(pid, 16).ok())
        .filter(|pid| *pid > 0)
    else {
        return false;
    };
    // Signal 0 only tests whether the recorded worker is still visible.
    unsafe { libc::kill(pid, 0) == 0 }
}

fn collect(
    source: &impl state::AccountSource,
    hooks: &impl state::FilesystemHooks,
) -> Result<Status, Box<dyn std::error::Error>> {
    let slots = Admission::load(&Admission::path(source)?, false)?.slots;
    let observed = state::observe(source, hooks)?;
    let now = epoch_ms(SystemTime::now());
    let mut live = BTreeMap::new();
    // Match the existing writer's segment limit. A partial final line is
    // expected if this snapshot overlaps an append or rotation.
    for log in observed.logs {
        for line in BufReader::new(log.take(state::WAIT_LOG_MAX_BYTES)).split(b'\n') {
            let line = line?;
            let Ok(event) = serde_json::from_slice::<Event>(&line) else {
                continue;
            };
            match event.event.as_str() {
                "acquired" => {
                    live.insert(event.run_id.clone(), event);
                }
                "completed" => {
                    live.remove(&event.run_id);
                }
                _ => {}
            }
        }
    }
    let mut running: Vec<_> = live
        .into_values()
        .filter(|event| worker_exists(&event.run_id))
        .map(|event| Running {
            repo: event.repo,
            command: event.command,
            elapsed_ms: Some(now.saturating_sub(event.timestamp_epoch_ms)),
        })
        .collect();
    if running.len() > observed.busy_slots {
        // Do not guess which log belongs to a lock if the snapshots disagree.
        running.clear();
    }
    running.sort_by_key(|check| std::cmp::Reverse(check.elapsed_ms));
    running.resize_with(observed.busy_slots, Running::default);
    Ok(Status {
        slots,
        running,
        waiting: observed.waiting,
        head_wait_ms: observed
            .head_since
            .map(|since| now.saturating_sub(epoch_ms(since))),
    })
}

pub(super) fn run(
    args: &[std::ffi::OsString],
    source: &impl state::AccountSource,
    hooks: &impl state::FilesystemHooks,
) -> i32 {
    let json = match args {
        [] => false,
        [arg] if arg == "--json" => true,
        _ => {
            eprintln!("usage: run-heavy-check status [--json]");
            return 2;
        }
    };
    let status = match collect(source, hooks) {
        Ok(status) => status,
        Err(error) => {
            eprintln!("run-heavy-check status: {error}");
            return state::UNAVAILABLE_EXIT;
        }
    };
    if json {
        println!(
            "{}",
            serde_json::to_string(&status).expect("serializable status")
        );
    } else {
        println!(
            "slots: {}; in use: {}; waiting: {}",
            status.slots,
            status.running.len(),
            status.waiting
        );
        for check in status.running {
            let elapsed = check.elapsed_ms.map(|ms| format!("{}s", ms / 1000));
            println!(
                "  {} / {} / {}",
                check.repo.as_deref().unwrap_or("unknown"),
                check.command.as_deref().unwrap_or("unknown"),
                elapsed.as_deref().unwrap_or("unknown")
            );
        }
        if status.waiting > 0 {
            let wait = status.head_wait_ms.map(|ms| format!("{}s", ms / 1000));
            println!("head wait: {}", wait.as_deref().unwrap_or("unknown"));
        }
    }
    0
}
