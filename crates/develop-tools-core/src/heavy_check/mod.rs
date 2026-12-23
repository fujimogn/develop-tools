//! Shared heavy-check admission core. No production path/skip environment overrides.
#[cfg(unix)]
mod config;
#[cfg(unix)]
pub mod state;

use std::time::{Duration, Instant};

/// Monotonic clock seam shared by queue waiting and family supervision.
pub trait Clock {
    fn now(&self) -> Duration;
    fn sleep(&self, duration: Duration);

    #[cfg(target_os = "linux")]
    fn wait_for_child(
        &self,
        _fd: std::os::fd::BorrowedFd<'_>,
        duration: Duration,
    ) -> std::io::Result<()> {
        self.sleep(duration);
        Ok(())
    }
}

pub struct MonotonicClock {
    origin: Instant,
}
impl Default for MonotonicClock {
    fn default() -> Self {
        Self {
            origin: Instant::now(),
        }
    }
}
impl Clock for MonotonicClock {
    fn now(&self) -> Duration {
        self.origin.elapsed()
    }
    fn sleep(&self, duration: Duration) {
        std::thread::sleep(duration);
    }

    #[cfg(target_os = "linux")]
    fn wait_for_child(
        &self,
        fd: std::os::fd::BorrowedFd<'_>,
        duration: Duration,
    ) -> std::io::Result<()> {
        supervisor::poll_child_exit(fd, Some(duration))
    }
}
#[cfg(unix)]
pub mod queue;

#[cfg(unix)]
pub mod supervisor;

#[cfg(unix)]
pub mod inherited;

#[cfg(unix)]
mod status;
#[cfg(unix)]
pub mod terminal;
#[cfg(unix)]
mod wait_log;

#[cfg(unix)]
pub mod events;

#[cfg(unix)]
use config::Admission;
#[cfg(unix)]
use events::Events;
#[cfg(unix)]
use inherited::InheritedSlot;
#[cfg(unix)]
use queue::Ticket;
#[cfg(unix)]
use serde_json::{Value, json};
#[cfg(unix)]
use state::{AccountSource, FilesystemHooks, Scope, StateLayout};
#[cfg(unix)]
use std::ffi::OsString;
#[cfg(unix)]
use std::io::{self, Read, Write};
#[cfg(unix)]
use std::os::fd::{AsRawFd, FromRawFd};
#[cfg(unix)]
use std::os::unix::net::UnixStream;
#[cfg(unix)]
use std::os::unix::process::{CommandExt, ExitStatusExt};
#[cfg(unix)]
use std::process::Command;
#[cfg(unix)]
use supervisor::{Family, SlotSender, Supervision};

#[cfg(unix)]
const HEARTBEAT: Duration = Duration::from_secs(30);
#[cfg(unix)]
const RESULT_FD_ENV: &str = "DEVELOP_HEAVY_CHECK_RESULT_FD";

/// Shared production/fixture entry. Only account/filesystem/clock are injectable;
/// production has no test path override or environment-only admission bypass.
/// This machine's `run-test-ramdisk` budget overrides (MiB, volumes) from the
/// account's heavy-check-slot.json. A missing file gives none.
#[cfg(any(target_os = "macos", test))]
#[cfg(unix)]
pub(crate) fn test_ramdisk_overrides() -> io::Result<(Option<u64>, Option<u64>)> {
    config::ramdisk_overrides(&Admission::path(&state::OsAccount)?)
}

#[cfg(unix)]
pub fn run(
    args: Vec<OsString>,
    source: &impl AccountSource,
    hooks: &impl FilesystemHooks,
    clock: &dyn Clock,
) -> i32 {
    if args.first().is_some_and(|a| a == "--help" || a == "-h") {
        print!(
            "{}",
            crate::cli_help::Help::new(
                "run-heavy-check [--executor-context=headless-sandbox] [--] <command...> | run-heavy-check status [--json]",
                "Run one heavy-check family with account-wide FIFO admission.",
                "host slots from ~/.config/develop-tools/heavy-check-slot.json (OS account home); one slot if missing or unreadable; load is recorded only; warn and run without a slot when safe state cannot be prepared for a new check; GITHUB_ACTIONS=true runs directly",
                "account cache tickets and locks, plus entry, wait time, one-minute load, and completion in ~/.cache/develop-tools/heavy-check/wait.jsonl; diagnostics on stderr only",
            )
            .exit("payload code (local 75 maps to 1); signal 128+signal; payload start failure 126/127; slot unavailable 75")
            .render()
        );
        return 0;
    }
    if args.first().is_some_and(|a| a == "--version") {
        println!("run-heavy-check {}", env!("CARGO_PKG_VERSION"));
        return 0;
    }
    if args.first().is_some_and(|arg| arg == "status") {
        return status::run(&args[1..], source, hooks);
    }
    let mut command_args = args;
    if command_args.first().is_some_and(|arg| {
        arg.as_encoded_bytes().starts_with(b"--executor-context=")
            && arg != "--executor-context=headless-sandbox"
    }) {
        eprintln!("run-heavy-check: unknown executor context");
        return 2;
    }
    let headless = command_args
        .first()
        .is_some_and(|a| a == "--executor-context=headless-sandbox");
    if headless {
        command_args.remove(0);
    }
    if command_args.first().is_some_and(|a| a == "--") {
        command_args.remove(0);
    } else if let Some(option) = command_args
        .first()
        .filter(|a| a.as_encoded_bytes().starts_with(b"-"))
    {
        // An option-looking first word is a usage mistake, not a command: stop
        // before any ticket or state exists. `--` is the only way to run it.
        eprintln!(
            "run-heavy-check: unknown option {}; to read the state use `run-heavy-check status [--json]`, to run a command that starts with `-` put `--` before it",
            option.to_string_lossy()
        );
        return 2;
    }
    if command_args.is_empty() {
        eprintln!("run-heavy-check: command required");
        return 2;
    }
    let ci = std::env::var_os("GITHUB_ACTIONS").is_some_and(|v| v == "true");
    let events = Events::from_environment();
    let result = (|| -> io::Result<i32> {
        if let Some(sender) = SlotSender::from_environment()? {
            sender.wait_for_supervisor()?;
            let mut report = match std::env::var_os(RESULT_FD_ENV) {
                None => None,
                Some(value) => {
                    let fd = value
                        .to_str()
                        .and_then(|v| v.parse::<i32>().ok())
                        .filter(|fd| *fd > 2)
                        .ok_or_else(|| io::Error::other("invalid result channel"))?;
                    let duplicate = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 3) };
                    if duplicate < 0 {
                        return Err(io::Error::last_os_error());
                    }
                    unsafe {
                        libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
                    }
                    Some(unsafe { UnixStream::from_raw_fd(duplicate) })
                }
            };
            return worker(
                &command_args,
                source,
                hooks,
                clock,
                &events,
                Some(sender),
                report.as_mut(),
                ci,
                headless,
                None,
            );
        }
        // Reuse the existing supervised group only after proving ownership.
        if !ci && let Some(reentry) = verified_reentry(source, hooks, headless)? {
            return worker(
                &command_args,
                source,
                hooks,
                clock,
                &events,
                None,
                None,
                ci,
                headless,
                Some(reentry),
            );
        }
        let _signals = Supervision::install()?;
        #[cfg(target_os = "linux")]
        let child_wake = supervisor::ChildWake::install()?;
        let (receiver, sender) = supervisor::slot_channel()?;
        let (result_read, result_write) = UnixStream::pair()?;
        let result_fd = result_write.as_raw_fd();
        let mut command = Command::new(std::env::current_exe()?);
        // Reexec exactly the original invocation, including fixture entry args.
        command
            .args(std::env::args_os().skip(1))
            .env(RESULT_FD_ENV, result_fd.to_string());
        sender.configure_worker(&mut command);
        events.configure_worker(&mut command);
        #[cfg(target_os = "linux")]
        child_wake.configure_worker(&mut command);
        unsafe {
            command.pre_exec(move || {
                if libc::fcntl(result_fd, libc::F_SETFD, 0) < 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = supervisor::spawn(&mut command)?;
        drop(sender);
        drop(result_write);
        let mut family = Family::new(child, receiver)?;
        #[cfg(target_os = "linux")]
        family.set_child_wake(child_wake);
        let mut foreground = match terminal::Foreground::transfer(family.group()) {
            Ok(value) => value,
            Err(error) => {
                family.signal(libc::SIGKILL, clock)?;
                retain_until_stopped(&mut family, clock);
                return Err(error);
            }
        };
        if family.start_worker().is_err() {
            family.signal(libc::SIGKILL, clock)?;
        }
        let code = retain_until_stopped(&mut family, clock);
        if foreground.restore().is_err() {
            eprintln!("heavy-check terminal foreground restore failed; preserving check result");
        }
        result_read.set_nonblocking(true)?;
        let mut reports = String::new();
        // The private protocol has at most two short frames. Do not wait for EOF
        // if a helper retained an unrelated descriptor outside the contract.
        let _ = result_read.take(4096).read_to_string(&mut reports);
        let values: Vec<Value> = reports
            .lines()
            .filter_map(|s| serde_json::from_str(s).ok())
            .collect();
        if let Some(start) = values.first() {
            let raw = values.get(1).unwrap_or(start);
            let check_ms =
                monotonic_ms().saturating_sub(start["acquiredMs"].as_u64().unwrap_or(0) as u128);
            eprintln!("completed after {}s; exit={code}", check_ms / 1000);
            let executed = start["executed"].as_bool().unwrap_or(true);
            let event = json!({"event":"completed", "lockWaitMs":start["lockWaitMs"], "checkMs":check_ms,
                "rawExit":raw["rawExit"], "rawSignal":raw["rawSignal"].as_i64().or_else(|| (executed && values.len() < 2 && code >= 128).then_some((code-128) as i64)),
                "result":code, "executed":executed, "isolated":start["isolated"], "context":start["context"]});
            wait_log::completed(source, hooks, &start["entry"], &event, false);
            events.emit(event);
        } else {
            unavailable(
                &events,
                clock,
                headless,
                ci,
                (code >= 128).then_some(code - 128),
            );
        }
        Ok(code)
    })();
    result.unwrap_or_else(|error| {
        // The worker's stderr is inherited by its supervisor. Keep the final
        // unavailable event in the supervisor and print only typed state diagnostics here.
        if let Some(state_error) = error
            .get_ref()
            .and_then(|cause| cause.downcast_ref::<state::StateError>())
        {
            eprintln!("run-heavy-check: {state_error}");
        }
        if std::env::var_os(inherited::CONTROL_FD_ENV).is_none() {
            unavailable(&events, clock, headless, ci, None);
        }
        75
    })
}

#[cfg(unix)]
fn retain_until_stopped(family: &mut Family, clock: &dyn Clock) -> i32 {
    match family.wait(clock, Duration::from_secs(5)) {
        Ok(code) => code,
        Err(_) => {
            eprintln!("heavy-check group stop unconfirmed; retaining slot");
            let real = MonotonicClock::default();
            while family
                .confirm_stopped(&real, Duration::from_secs(1))
                .is_err()
            {}
            1
        }
    }
}
#[cfg(unix)]
fn unavailable(
    events: &Events,
    clock: &dyn Clock,
    headless: bool,
    ci: bool,
    raw_signal: Option<i32>,
) {
    eprintln!(
        "lock unavailable after {}s; tests not run",
        clock.now().as_secs()
    );
    events.emit(
        json!({"event":"unavailable", "lockWaitMs":clock.now().as_millis(), "checkMs":0,
        "rawExit":null, "rawSignal":raw_signal, "result":75, "executed":false, "isolated":headless, "context": if ci {"ci"} else if headless {"headless-sandbox"} else {"host"}}),
    );
}

#[cfg(unix)]
struct Reentry {
    slot: InheritedSlot,
    admission: Admission,
    context: &'static str,
}

#[cfg(unix)]
fn verified_reentry(
    source: &impl AccountSource,
    hooks: &impl FilesystemHooks,
    headless: bool,
) -> io::Result<Option<Reentry>> {
    if std::env::var_os(inherited::SLOT_FD_ENV).is_none() {
        return Ok(None);
    }
    let prepared = if headless {
        state::prepare_headless(source, hooks)
    } else {
        state::prepare(source, &StateLayout::default(), hooks)
    };
    let Ok(mut state) = prepared else {
        // The worker reports state-unavailable and runs the payload if it
        // cannot prepare a safe state either.
        return Ok(None);
    };
    let context = state.scope().context();
    let admission = if context == "host" {
        Admission::path(source)
            .and_then(|path| Admission::load(&path, false))
            .map_err(rejected_inheritance)?
    } else {
        Admission::default()
    };
    state
        .configure_slots(admission.slots, hooks)
        .map_err(rejected_inheritance)?;
    if context == "host" {
        state
            .discover_retired_slots(hooks)
            .map_err(rejected_inheritance)?;
    }
    let slot = InheritedSlot::from_environment(&state).map_err(|error| match error {
        state::StateError::Io { error, .. } => rejected_inheritance(error),
        error => rejected_inheritance(error),
    })?;
    Ok(slot.map(|slot| Reentry {
        slot,
        admission,
        context,
    }))
}

#[cfg(unix)]
fn rejected_inheritance(reason: impl std::fmt::Display) -> io::Error {
    eprintln!("run-heavy-check: rejected inherited slot: {reason}");
    io::Error::other("inherited heavy-check slot rejected")
}

#[allow(clippy::too_many_arguments)]
#[cfg(unix)]
fn worker(
    args: &[OsString],
    source: &impl AccountSource,
    hooks: &impl FilesystemHooks,
    clock: &dyn Clock,
    events: &Events,
    sender: Option<SlotSender>,
    mut report: Option<&mut UnixStream>,
    ci: bool,
    headless: bool,
    reentry: Option<Reentry>,
) -> io::Result<i32> {
    let start = clock.now();
    let mut inherited = None;
    let mut isolated = headless;
    let mut admission = Admission::default();
    let mut context = if ci {
        "ci"
    } else if headless {
        "headless-sandbox"
    } else {
        "host"
    };
    let reused = reentry.is_some();
    let state = if let Some(reentry) = reentry {
        eprintln!("run-heavy-check: reused inherited slot");
        context = reentry.context;
        isolated = context != "host";
        admission = reentry.admission;
        inherited = Some(reentry.slot);
        None
    } else if ci {
        None
    } else {
        let prepared = if headless {
            state::prepare_headless(source, hooks)
        } else {
            state::prepare(source, &StateLayout::default(), hooks)
        };
        match prepared {
            Ok(state) => Some(state),
            Err(error) => {
                eprintln!("run-heavy-check: warning: {error}; running without a slot");
                context = "state-unavailable";
                None
            }
        }
    };
    let entry = if state.is_some() || reused {
        wait_log::entry(args)
    } else {
        Value::Null
    };
    if let Some(mut state) = state {
        // A state that became usable after the supervisor checked it still
        // must not enqueue a caller that requested inherited admission.
        if std::env::var_os(inherited::SLOT_FD_ENV).is_some() {
            return Err(rejected_inheritance(
                "descriptor was not verified against this state",
            ));
        }
        if let Scope::Isolated { account_errno } = state.scope() {
            eprintln!("account state write denied (errno {account_errno}); using isolated HOME");
            isolated = true;
            context = "write-denial-fallback";
        }
        let policy = if isolated {
            None
        } else {
            let path = Admission::path(source)?;
            admission = Admission::load(&path, false)
                .inspect_err(|error| eprintln!("heavy-check policy: {error}"))?;
            Some(path)
        };
        state
            .configure_slots(admission.slots, hooks)
            .map_err(io::Error::other)?;
        let slot = {
            let mut ticket = Ticket::register(state).map_err(io::Error::other)?;
            eprintln!("queued ticket={}", ticket.number());
            events.emit(json!({"event":"queued", "ticket":ticket.number(), "executed":false, "isolated":isolated, "context":context, "lockWaitMs":0, "checkMs":0}));
            let mut heartbeat = clock.now() + HEARTBEAT;
            let mut warned_about_policy = false;
            loop {
                let acquired = ticket.try_acquire_with(|state| {
                    if let Some(path) = &policy {
                        match Admission::load(path, true) {
                            Ok(current) => {
                                state.configure_slots(current.slots, hooks)?;
                                admission = current;
                                warned_about_policy = false;
                            }
                            Err(error) if !warned_about_policy => {
                                eprintln!("heavy-check policy: {error}; keeping the last valid settings");
                                warned_about_policy = true;
                            }
                            Err(_) => {}
                        }
                        state.discover_retired_slots(hooks)?;
                    }
                    Ok(())
                }).map_err(io::Error::other)?;
                if let Some(acquired) = acquired {
                    let wait = clock.now().saturating_sub(start);
                    inherited = Some(
                        InheritedSlot::validate(ticket.state(), acquired.file().as_raw_fd())
                            .map_err(io::Error::other)?,
                    );
                    if !isolated {
                        let load1 = hooks.load1().ok();
                        wait_log::acquired(ticket.state(), &entry, wait, load1);
                    }
                    break acquired;
                }
                if clock.now() >= heartbeat {
                    let head = ticket
                        .head_number()
                        .map_err(io::Error::other)?
                        .unwrap_or(ticket.number());
                    eprintln!(
                        "still waiting after {}s; head ticket={head}",
                        clock.now().saturating_sub(start).as_secs()
                    );
                    heartbeat = clock.now() + HEARTBEAT;
                }
                clock.sleep(queue::RETRY_INTERVAL);
            }
        };
        if let Some(sender) = &sender {
            sender.send(slot.file())?;
        }
    }
    drop(sender);
    let acquired = clock.now();
    let acquired_tick = monotonic_ms();
    let wait = acquired.saturating_sub(start).as_millis();
    if ci || inherited.is_some() {
        eprintln!("acquired after {}s", wait / 1000);
        events.emit(json!({"event":"acquired", "reused":reused, "lockWaitMs":wait, "checkMs":0, "executed":false, "isolated":isolated, "context":context}));
    }
    let mut command = Command::new(&args[0]);
    command
        .args(&args[1..])
        .env_remove(RESULT_FD_ENV)
        .env_remove(events::EVENT_FD_ENV)
        .env_remove(inherited::SLOT_FD_ENV);
    if !ci {
        for (key, value) in [
            ("CARGO_BUILD_JOBS", admission.cargo_build_jobs),
            ("NEXTEST_TEST_THREADS", admission.nextest_test_threads),
            ("DEVELOP_TEST_WORKERS", admission.nextest_test_threads),
        ] {
            if std::env::var_os(key).is_none() {
                command.env(key, value.to_string());
            }
        }
    }
    if let Some(inherited) = &inherited {
        inherited.configure_payload(&mut command);
    }
    let child = supervisor::spawn(&mut command);
    let executed = child.is_ok();
    let start_report = json!({"lockWaitMs":wait,"acquiredMs":acquired_tick,"isolated":isolated,"context":context,"entry":entry,"executed":executed});
    if let Some(report) = report.as_mut() {
        writeln!(report, "{start_report}")?;
    }
    let (raw, signal, code) = match child {
        Ok(child) => {
            let status = child.wait_with_output()?.status;
            let raw = status.code();
            let signal = status.signal();
            (
                raw,
                signal,
                raw.unwrap_or_else(|| 128 + signal.unwrap_or(1)),
            )
        }
        Err(error) => {
            eprintln!("run-heavy-check: payload_start_failed: {error}");
            let code = if error.kind() == io::ErrorKind::NotFound {
                127
            } else {
                126
            };
            (None, None, code)
        }
    };
    let result = if !ci && code == 75 { 1 } else { code };
    let end = json!({"rawExit":raw,"rawSignal":signal});
    if let Some(report) = report.as_mut() {
        let _ = writeln!(report, "{end}");
    } else {
        eprintln!(
            "completed after {}s; exit={result}",
            clock.now().saturating_sub(acquired).as_secs()
        );
        let event = json!({"event":"completed", "lockWaitMs":wait,"checkMs":clock.now().saturating_sub(acquired).as_millis(),
            "rawExit":raw,"rawSignal":signal,"result":result,"executed":executed,"isolated":isolated,"context":context});
        wait_log::completed(source, hooks, &entry, &event, reused);
        events.emit(event);
    }
    Ok(result)
}

#[cfg(unix)]
fn monotonic_ms() -> u128 {
    let mut value: libc::timespec = unsafe { std::mem::zeroed() };
    assert_eq!(
        unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut value) },
        0
    );
    value.tv_sec as u128 * 1000 + value.tv_nsec as u128 / 1_000_000
}
