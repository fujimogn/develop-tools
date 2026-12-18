//! Optional APFS scratch space for local test callbacks.
//!
//! This module holds what every platform shares: the request, the callback's
//! environment and the SSD path. The RAM volume lives in [`ram`] (macOS).

use std::path::Path;
use std::process::Command;

#[cfg(any(target_os = "macos", test))]
mod deadline;
mod options;
mod process;
#[cfg(any(target_os = "macos", test))]
mod ram;
mod report;
mod wake;

pub use options::{MAX_SIZE_MIB, Options, SUPPORTED_PROTOCOLS, supports_protocol};
pub use report::Reason;
use report::{note, timed};

const MODE: &str = "DEVELOP_TEST_RAMDISK_MODE";
const SCRATCH: &str = "DEVELOP_TEST_RAMDISK_SCRATCH";
const FIXTURE: &str = "DEVELOP_TEST_RAMDISK_FIXTURE_";

pub fn run(options: Options) -> i32 {
    report::name_run(format!(
        "{}-{}-{}",
        options.repository,
        options.check,
        std::process::id()
    ));
    if let Err(error) = process::install_signal_handlers() {
        note(Reason::SignalSetupFailed, &error);
        return 1;
    }
    if std::env::var_os("CI")
        .is_some_and(|value| !value.is_empty() && value != "false" && value != "0")
    {
        return fallback(
            &options,
            Reason::Ci,
            "RAM scratch space is opt-in for local checks",
        );
    }
    #[cfg(target_os = "macos")]
    {
        ram::supervise(&options, &ram::account_root(), &ram::MacDisk)
    }
    #[cfg(not(target_os = "macos"))]
    fallback(
        &options,
        Reason::UnsupportedPlatform,
        "APFS RAM scratch space requires macOS",
    )
}

/// Print what each RAM reservation of this account holds and what the next
/// run will do with it. Reads only: no lock, no writes. Exit codes: 0 when
/// nothing is left over, 3 when the next run recovers every leftover, 4 when
/// a leftover needs a person, 1 when status could not be read.
pub fn status(json: bool) -> i32 {
    #[cfg(target_os = "macos")]
    {
        ram::status(&ram::account_root(), &ram::MacDisk, json)
    }
    #[cfg(not(target_os = "macos"))]
    {
        if json {
            println!("{{\"version\":1,\"supported\":false,\"reservations\":[]}}");
        } else {
            println!("No RAM reservations: APFS RAM volumes require macOS.");
        }
        0
    }
}

/// The callback, with the RAM paths when `mount` is ready and SSD otherwise.
/// Inherited values of the same names never reach it.
fn callback(options: &Options, mount: Option<&Path>) -> Command {
    let mut command = Command::new(&options.command[0]);
    command.args(&options.command[1..]);
    for (name, _) in std::env::vars_os() {
        if name == MODE || name == SCRATCH || name.to_string_lossy().starts_with(FIXTURE) {
            command.env_remove(name);
        }
    }
    command.env(MODE, if mount.is_some() { "ram" } else { "ssd" });
    if let Some(mount) = mount {
        command.env(SCRATCH, mount.join("scratch"));
        for name in &options.fixtures {
            let key = format!("{FIXTURE}{}", name.to_ascii_uppercase().replace('-', "_"));
            command.env(key, mount.join(format!("fixture-{name}")));
        }
    }
    command
}

fn fallback(options: &Options, reason: Reason, detail: &str) -> i32 {
    if let Some(signal) = process::interruption() {
        return 128 + signal;
    }
    note(reason, &format!("{detail}; using SSD"));
    match timed("callback", || {
        process::run_callback(
            &mut callback(options, None),
            process::Supervision::Ssd,
            |_| Ok(()),
        )
    }) {
        Ok(result) => result.code,
        Err(error) => {
            note(Reason::CallbackFailed, &error.detail);
            1
        }
    }
}

/// Start this test binary again as another process running only `test`
/// (a path below the crate root, as `module_path!()` gives it).
#[cfg(test)]
fn rerun_test(module: &str, test: &str) -> Command {
    let module = module.split_once("::").map_or(module, |(_, rest)| rest);
    let mut command = Command::new(std::env::current_exe().unwrap());
    command.args(["--exact", &format!("{module}::{test}"), "--nocapture"]);
    command
}
