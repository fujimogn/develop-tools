//! The RAM volume: supervision of one run, its reservation and the disk.
//!
//! - [`lifecycle`] decides: reserve, prepare, finish and recover reservations.
//! - [`store`] keeps the reservation records and the shared lock.
//! - [`macos`] observes and changes disks; [`disk_model`] judges observations.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use super::deadline::Deadline;
use super::{Options, Reason, callback, fallback, note, process, timed};

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod darwin;
mod disk_model;
mod lifecycle;
mod macos;
mod status;
mod store;
#[cfg(test)]
mod tests;

#[cfg(target_os = "macos")]
pub(super) use macos::MacDisk;
#[cfg(target_os = "macos")]
pub(super) use status::report as status;

const PREPARE: Duration = Duration::from_secs(30);
const CLEANUP: Duration = Duration::from_secs(15);
/// Default share of physical memory that RAM volumes may hold together.
const BUDGET_EIGHTHS: u64 = 3;
/// Default count of RAM volumes held at once.
const DEFAULT_VOLUMES: u64 = 4;

/// The account's private state root. Nothing outside this account can create it.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(super) fn account_root() -> PathBuf {
    let uid = unsafe { libc::geteuid() };
    Path::new("/private/tmp").join(format!("develop-test-ramdisk-{uid}"))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::test_ramdisk) struct Volume {
    raw: String,
    container: String,
    device: String,
    uuid: String,
    name: String,
}

/// Publishes whether a disk mutation may be in flight: true before the
/// command starts, false once it has certainly ended.
pub(in crate::test_ramdisk) type Mutation<'a> = dyn FnMut(bool) -> Result<(), String> + 'a;

pub(in crate::test_ramdisk) trait DiskOps {
    fn boot_id(&self, deadline: Deadline) -> Result<String, String>;
    /// When this host booted. A record last written before it cannot
    /// belong to a RAM volume that still exists.
    fn booted_at(&self, deadline: Deadline) -> Result<SystemTime, String>;
    /// The host's memory now.
    fn host(&self, deadline: Deadline) -> Result<Host, String>;
    /// This machine's overrides of the budget.
    fn overrides(&self) -> Result<Overrides, String>;
    fn attach(
        &self,
        mib: u64,
        deadline: Deadline,
        mark: &mut Mutation<'_>,
    ) -> Result<String, String>;
    fn create_volume(
        &self,
        raw: &str,
        name: &str,
        deadline: Deadline,
        mark: &mut Mutation<'_>,
    ) -> Result<Volume, String>;
    fn mount(
        &self,
        volume: &Volume,
        path: &Path,
        deadline: Deadline,
        mark: &mut Mutation<'_>,
    ) -> Result<(), String>;
    /// Observe whether an attached volume can be detached, without modifying it.
    fn observe_unused_volume(
        &self,
        volume: &Volume,
        path: &Path,
        deadline: Deadline,
    ) -> Result<(), String>;
    fn release_volume(
        &self,
        volume: &Volume,
        path: &Path,
        deadline: Deadline,
        mark: &mut Mutation<'_>,
    ) -> Result<bool, String>;
    fn detach_raw(
        &self,
        raw: &str,
        deadline: Deadline,
        mark: &mut Mutation<'_>,
    ) -> Result<(), String>;
    /// Whether `raw` and every device derived from it are gone.
    fn raw_absent(&self, raw: &str, deadline: Deadline) -> Result<bool, String>;
    /// [`Self::raw_absent`] for each of `raws`, from one observation.
    fn raws_absent(&self, raws: &[&str], deadline: Deadline) -> Result<Vec<bool>, String> {
        raws.iter()
            .map(|raw| self.raw_absent(raw, deadline))
            .collect()
    }
    /// The APFS volume named `name` on the container whose only store is
    /// `raw`: binds an unrecorded volume to this run by its unique name.
    fn named_volume(
        &self,
        raw: &str,
        name: &str,
        deadline: Deadline,
    ) -> Result<Option<Volume>, String>;
    /// Whether every RAM image belongs to one of `live_raws`. Used when a
    /// reservation never recorded its raw device.
    fn no_unclaimed_ram_image(
        &self,
        live_raws: &HashSet<String>,
        deadline: Deadline,
    ) -> Result<bool, String>;
}

/// What the host's memory can give RAM volumes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::test_ramdisk) struct Host {
    pub(in crate::test_ramdisk) physical_mib: u64,
    /// Memory free now.
    pub(in crate::test_ramdisk) available_mib: u64,
}

/// A machine's overrides, from `testRamdiskMib` and `testRamdiskVolumes` in
/// its heavy-check-slot.json.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::test_ramdisk) struct Overrides {
    pub(in crate::test_ramdisk) mib: Option<u64>,
    pub(in crate::test_ramdisk) volumes: Option<u64>,
}

/// How much RAM all volumes of this account may hold together.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Budget {
    pub(super) mib: u64,
    pub(super) volumes: u64,
}

impl Budget {
    /// 3/8 of physical memory and 4 volumes, unless the machine overrides them.
    pub(super) fn of(host: Host, overrides: Overrides) -> Self {
        Self {
            mib: overrides
                .mib
                .unwrap_or(host.physical_mib / 8 * BUDGET_EIGHTHS),
            volumes: overrides.volumes.unwrap_or(DEFAULT_VOLUMES),
        }
    }
}

#[derive(Debug)]
enum PrepareFailure {
    /// Nothing of this run is left on disk: the callback can use SSD.
    Unavailable(Reason, String),
    /// This run may have left a disk change behind. The callback does not run.
    Uncertain(String),
}

struct Ready {
    dir: PathBuf,
    state: store::Reservation,
}

fn interrupted_code() -> Option<i32> {
    process::interruption().map(|signal| 128 + signal)
}

pub(super) fn supervise(options: &Options, root: &Path, disk: &impl DiskOps) -> i32 {
    let mut ready = match timed("prepare", || {
        lifecycle::prepare(options, root, disk, Deadline::after(PREPARE))
    }) {
        Ok(ready) => ready,
        Err(PrepareFailure::Unavailable(reason, detail)) => {
            return fallback(options, reason, &detail);
        }
        Err(PrepareFailure::Uncertain(detail)) => {
            note(
                Reason::PrepareStateUnknown,
                &format!(
                    "{detail}. The callback did not run. Later runs use SSD until one can confirm the disk is gone; see `run-test-ramdisk status`"
                ),
            );
            return interrupted_code().unwrap_or(1);
        }
    };
    let mount = ready.dir.join("mount");
    if let Some(code) = interrupted_code() {
        lifecycle::finish(root, &mut ready, disk, true);
        return code;
    }
    let launch = store::launch_file(&ready.dir).and_then(|file| {
        ready.state.update(&ready.dir, |state| {
            state.callback = store::Callback::Launching
        })?;
        Ok(file)
    });
    let launch = match launch {
        Ok(file) => file,
        Err(error) => {
            note(
                Reason::CallbackRecordFailed,
                &format!("{error}; the callback did not run"),
            );
            lifecycle::finish(root, &mut ready, disk, true);
            return 1;
        }
    };
    let mut command = callback(options, Some(&mount));
    process::announce_group(&mut command, launch);
    let result = timed("callback", || {
        process::run_callback(&mut command, process::Supervision::Ram, |pid| {
            ready.state.update(&ready.dir, |state| {
                state.callback = store::Callback::Running { group: pid };
            })
        })
    });
    let (code, group_gone) = match result {
        Ok(result) => (result.code, result.group_gone),
        Err(error) => {
            note(Reason::CallbackFailed, &error.detail);
            // Spawn or state publication may have failed partway through
            // launch; the volume is released only if the group was stopped.
            (interrupted_code().unwrap_or(1), error.group_gone)
        }
    };
    let clean = lifecycle::finish(root, &mut ready, disk, group_gone);
    interrupted_code().unwrap_or(if code == 0 && !clean { 1 } else { code })
}
