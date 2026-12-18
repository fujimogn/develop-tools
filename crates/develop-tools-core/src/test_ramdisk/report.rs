//! Diagnostics on stderr and the optional timing file.
//!
//! Every stderr line is `run-test-ramdisk: <code>: <detail>`. The codes are
//! [`Reason`]; the README lists them with what to do next.

use std::fs::OpenOptions;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::sync::OnceLock;
use std::time::Instant;

const TIMING: &str = "DEVELOP_TEST_RAMDISK_TIMING";

/// Why the tool reports something. The code is a stable contract.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    InvalidArguments,
    SignalSetupFailed,
    Ci,
    UnsupportedPlatform,
    LockBusy,
    ReservationPending,
    ReservationLimit,
    CapacityExceeded,
    MemoryPressure,
    PrepareFailed,
    PrepareStateUnknown,
    CallbackStartFailed,
    CallbackRecordFailed,
    CallbackFailed,
    CallbackJobControlStop,
    CleanupDeferred,
    ReservationRetained,
    ReservationRecovered,
    ReservationUnreadable,
    RecoveryFailed,
}

impl Reason {
    pub const ALL: [Self; 20] = [
        Self::InvalidArguments,
        Self::SignalSetupFailed,
        Self::Ci,
        Self::UnsupportedPlatform,
        Self::LockBusy,
        Self::ReservationPending,
        Self::ReservationLimit,
        Self::CapacityExceeded,
        Self::MemoryPressure,
        Self::PrepareFailed,
        Self::PrepareStateUnknown,
        Self::CallbackStartFailed,
        Self::CallbackRecordFailed,
        Self::CallbackFailed,
        Self::CallbackJobControlStop,
        Self::CleanupDeferred,
        Self::ReservationRetained,
        Self::ReservationRecovered,
        Self::ReservationUnreadable,
        Self::RecoveryFailed,
    ];

    pub fn code(self) -> &'static str {
        match self {
            Self::InvalidArguments => "invalid_arguments",
            Self::SignalSetupFailed => "signal_setup_failed",
            Self::Ci => "ci",
            Self::UnsupportedPlatform => "unsupported_platform",
            Self::LockBusy => "lock_busy",
            Self::ReservationPending => "reservation_pending",
            Self::ReservationLimit => "reservation_limit",
            Self::CapacityExceeded => "capacity_exceeded",
            Self::MemoryPressure => "memory_pressure",
            Self::PrepareFailed => "prepare_failed",
            Self::PrepareStateUnknown => "prepare_state_unknown",
            Self::CallbackStartFailed => "callback_start_failed",
            Self::CallbackRecordFailed => "callback_record_failed",
            Self::CallbackFailed => "callback_failed",
            Self::CallbackJobControlStop => "callback_job_control_stop",
            Self::CleanupDeferred => "cleanup_deferred",
            Self::ReservationRetained => "reservation_retained",
            Self::ReservationRecovered => "reservation_recovered",
            Self::ReservationUnreadable => "reservation_unreadable",
            Self::RecoveryFailed => "recovery_failed",
        }
    }
}

impl std::fmt::Display for Reason {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.code())
    }
}

pub(super) fn note(reason: Reason, detail: &str) {
    say(&format!("{reason}: {detail}"));
}

/// Diagnostics never stop the run: a closed or broken stderr is ignored.
pub(super) fn say(message: &str) {
    let _ = writeln!(std::io::stderr(), "run-test-ramdisk: {message}");
}

static RUN: OnceLock<String> = OnceLock::new();

/// Name this process's run in timing lines, so concurrent runs that share a
/// timing file stay apart. The first name wins.
pub(super) fn name_run(name: String) {
    let _ = RUN.set(name);
}

/// Append `run-test-ramdisk: timing: run=<run> stage=<stage> ms=<ms>` to the
/// timing file, when one is set. `stage` has no spaces.
pub(super) fn timed<T>(stage: impl std::fmt::Display, run: impl FnOnce() -> T) -> T {
    let Some(path) = std::env::var_os(TIMING).filter(|path| !path.is_empty()) else {
        return run();
    };

    let started = Instant::now();
    let result = run();
    let elapsed = started.elapsed().as_millis();
    // Timing must not compete with stderr diagnostics. Only append to a
    // regular file, and avoid waiting for a reader when opening a FIFO.
    let output = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW | libc::O_NOCTTY)
        .open(path);
    if let Ok(mut file) = output
        && file.metadata().is_ok_and(|metadata| metadata.is_file())
    {
        let run = RUN.get().map_or("unnamed", String::as_str);
        let line = format!("run-test-ramdisk: timing: run={run} stage={stage} ms={elapsed}\n");
        let _ = file.write_all(line.as_bytes());
    }
    result
}
