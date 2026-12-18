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

#[cfg(target_os = "macos")]
fn process_start_lower_ms(pid: i32) -> Option<u128> {
    let mut info = std::mem::MaybeUninit::<libc::proc_bsdinfo>::uninit();
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as i32;
    // The kernel fills proc_bsdinfo when this flavor returns its full size.
    let read = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTBSDINFO,
            0,
            info.as_mut_ptr().cast(),
            size,
        )
    };
    if read != size {
        return None;
    }
    let info = unsafe { info.assume_init() };
    if info.pbi_pid != pid as u32 || info.pbi_start_tvsec == 0 || info.pbi_start_tvusec >= 1_000_000
    {
        return None;
    }
    Some(u128::from(info.pbi_start_tvsec) * 1_000 + u128::from(info.pbi_start_tvusec) / 1_000)
}

#[cfg(target_os = "linux")]
fn linux_start_ticks(stat: &str) -> Option<u128> {
    // The command name is parenthesized and can itself contain spaces and ')'.
    // The fields after its final ')' begin with field 3, the process state.
    stat.rsplit_once(')')?
        .1
        .split_ascii_whitespace()
        .nth(19)?
        .parse::<u64>()
        .ok()
        .map(u128::from)
}

#[cfg(target_os = "linux")]
fn process_start_lower_ms(pid: i32) -> Option<u128> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let ticks = linux_start_ticks(&stat)?;
    // SAFETY: sysconf reads the system clock tick rate.
    let ticks_per_second = u128::try_from(unsafe { libc::sysconf(libc::_SC_CLK_TCK) }).ok()?;
    if ticks_per_second == 0 {
        return None;
    }

    // Field 22 uses time since boot including suspend. Read the wall clock
    // first so a delay between samples can only make the start look earlier.
    let mut uptime = std::mem::MaybeUninit::<libc::timespec>::uninit();
    let before = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_nanos();
    if unsafe { libc::clock_gettime(libc::CLOCK_BOOTTIME, uptime.as_mut_ptr()) } != 0 {
        return None;
    }
    // clock_gettime filled the timespec on success.
    let uptime = unsafe { uptime.assume_init() };
    let uptime_ns = u128::try_from(uptime.tv_sec).ok()? * 1_000_000_000
        + u128::try_from(uptime.tv_nsec).ok()?;
    let start_since_boot_ns = ticks * 1_000_000_000 / ticks_per_second;
    Some((before.checked_sub(uptime_ns)? + start_since_boot_ns) / 1_000_000)
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn process_start_lower_ms(_pid: i32) -> Option<u128> {
    None
}

fn identify(event: Event, now: u64, start_lower_ms: Option<u128>) -> Option<Running> {
    if start_lower_ms.is_some_and(|start| start > u128::from(event.timestamp_epoch_ms)) {
        return None;
    }
    Some(Running {
        repo: event.repo,
        command: event.command,
        elapsed_ms: Some(now.saturating_sub(event.timestamp_epoch_ms)),
    })
}

fn running_worker(event: Event, now: u64) -> Option<Running> {
    let (pid, _) = event.run_id.split_once('-')?;
    let pid = i32::from_str_radix(pid, 16).ok().filter(|pid| *pid > 0)?;
    // Signal 0 checks whether this account can signal the PID.
    if unsafe { libc::kill(pid, 0) } != 0 {
        return None;
    }
    identify(event, now, process_start_lower_ms(pid))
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
        .filter_map(|event| running_worker(event, now))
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

#[cfg(test)]
mod tests {
    use super::*;

    fn acquired_event() -> Event {
        Event {
            event: "acquired".into(),
            run_id: "a-1".into(),
            timestamp_epoch_ms: 1,
            repo: Some("repo".into()),
            command: Some("cargo test".into()),
        }
    }

    #[test]
    fn status_shows_the_name_when_process_start_overlaps_acquisition() {
        let running = identify(acquired_event(), 2, Some(1)).unwrap();
        assert_eq!(running.repo.as_deref(), Some("repo"));
    }

    #[test]
    fn status_shows_the_name_when_process_start_is_unavailable() {
        let running = identify(acquired_event(), 2, None).unwrap();
        assert_eq!(running.repo.as_deref(), Some("repo"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_process_start_reads_stat_after_command_and_uses_epoch_time() {
        assert_eq!(
            linux_start_ticks(
                "42 (name) with spaces) S 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 1234 99"
            ),
            Some(1234)
        );
        assert_eq!(linux_start_ticks("42 (short) S 1 2"), None);
        let start = process_start_lower_ms(std::process::id() as i32).unwrap();
        let now = epoch_ms(SystemTime::now());
        assert!(start > 0 && start <= u128::from(now));
    }
}
