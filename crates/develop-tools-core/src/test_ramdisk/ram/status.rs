//! `run-test-ramdisk status`: what each reservation holds and what the next
//! run will do with it.
//!
//! Status only reads. It takes no lock and writes nothing, so it never waits
//! for or slows a running run. A record is replaced by rename, so a read sees
//! the old or the new record, never a partial one.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Serialize;

use super::lifecycle::{
    Processes, Standing, change_in_flight, standing, unreadable_from_earlier_boot,
    unrecorded_may_own_image,
};
use super::store::{self, Callback, Disk, Record, Reservation};
use super::{Budget, DiskOps, Volume};
use crate::test_ramdisk::deadline::Deadline;
use crate::test_ramdisk::{MAX_SIZE_MIB, Reason};

const OBSERVE: Duration = Duration::from_secs(10);
const FORMAT_VERSION: u32 = 1;

/// Exit codes, part of the public contract.
pub(in crate::test_ramdisk) const CLEAR: i32 = 0;
pub(in crate::test_ramdisk) const FAILED: i32 = 1;
pub(in crate::test_ramdisk) const RECOVERABLE: i32 = 3;
pub(in crate::test_ramdisk) const STUCK: i32 = 4;

#[derive(Debug, Serialize)]
pub(super) struct Status {
    version: u32,
    /// Always true here: RAM volumes exist on macOS. Elsewhere status prints
    /// only `version`, `supported: false` and no reservations.
    supported: bool,
    root: PathBuf,
    /// What the reservations that stay after the next run's recovery hold.
    held_reservations: u64,
    held_mib: u64,
    budget_mib: u64,
    max_reservations: u64,
    /// Memory free now; a run whose total would exceed it uses SSD.
    available_mib: u64,
    /// Why a new run would use SSD now, before its own recovery.
    blocked_by: Vec<Block>,
    pub(super) reservations: Vec<Entry>,
}

#[derive(Debug, Serialize)]
struct Block {
    code: &'static str,
    detail: String,
}

#[derive(Debug, Serialize)]
pub(super) struct Entry {
    pub(super) path: PathBuf,
    /// `readable`, `unreadable` or `unrecorded`.
    pub(super) record: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) mib: Option<u64>,
    /// How far the run got. See [`stage`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) stage: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) owner: Option<Proc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) callback: Option<Proc>,
    pub(super) mutation_pending: bool,
    /// `live`, `settling`, `abandoned`, `other_boot` or `unknown`.
    pub(super) standing: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) settles_at: Option<u64>,
    /// `none`, `present`, `gone`, `unknown`, or `not_observed` while in use.
    pub(super) disk: &'static str,
    /// `keeps`, `recovers`, `recovers_after_settling` or `cannot_recover`.
    pub(super) next_run: &'static str,
    pub(super) detail: String,
    /// A disk change that may still be in flight stops new RAM volumes.
    #[serde(skip)]
    change_in_flight: bool,
    /// A RAM image that may be this unrecorded run's stops new RAM volumes.
    #[serde(skip)]
    unclaimed_image: bool,
}

#[derive(Debug, Serialize)]
pub(super) struct Proc {
    pub(super) id: u32,
    pub(super) alive: bool,
}

impl Status {
    pub(super) fn exit_code(&self) -> i32 {
        let next = |value| {
            self.reservations
                .iter()
                .any(|entry| entry.next_run == value)
        };
        if next("cannot_recover") {
            STUCK
        } else if next("recovers") || next("recovers_after_settling") {
            RECOVERABLE
        } else {
            CLEAR
        }
    }

    pub(super) fn render(&self) -> String {
        let mut out = String::new();
        if self.reservations.is_empty() {
            out.push_str(&format!(
                "No RAM reservations in {}.\n",
                self.root.display()
            ));
        } else {
            out.push_str(&format!(
                "{} RAM reservation(s) in {}:\n",
                self.reservations.len(),
                self.root.display()
            ));
        }
        for entry in &self.reservations {
            out.push_str(&format!("\n{}\n", entry.path.display()));
            if let Some(stage) = entry.stage {
                out.push_str(&format!(
                    "  stage: {stage}{}, {} MiB\n",
                    if entry.mutation_pending {
                        " (disk change in progress)"
                    } else {
                        ""
                    },
                    entry.mib.unwrap_or_default()
                ));
            } else {
                out.push_str(&format!("  record: {}\n", entry.record));
            }
            for (label, process) in [("owner", &entry.owner), ("callback group", &entry.callback)] {
                if let Some(process) = process {
                    let alive = if process.alive { "running" } else { "gone" };
                    out.push_str(&format!("  {label}: {} ({alive})\n", process.id));
                }
            }
            out.push_str(&format!("  disk: {}\n", entry.disk));
            out.push_str(&format!(
                "  next run: {}: {}\n",
                entry.next_run, entry.detail
            ));
        }
        out.push_str(&format!(
            "\nAfter recovery: {} of {} reservations and {} of {} MiB held; {} MiB of memory free now.\n",
            self.held_reservations,
            self.max_reservations,
            self.held_mib,
            self.budget_mib,
            self.available_mib
        ));
        if self.blocked_by.is_empty() {
            out.push_str("New runs can use RAM.\n");
        } else {
            out.push_str("New runs use SSD now:\n");
            for block in &self.blocked_by {
                out.push_str(&format!("  {}: {}\n", block.code, block.detail));
            }
        }
        out
    }
}

/// Read every reservation under `root` and observe, without changing
/// anything, what the next run would do with it.
pub(super) fn collect(root: &Path, disk: &impl DiskOps) -> Result<Status, String> {
    let deadline = Deadline::after(OBSERVE);
    let host = disk.host(deadline)?;
    let budget = Budget::of(host, disk.overrides()?);
    let mut status = Status {
        version: FORMAT_VERSION,
        supported: true,
        root: root.to_owned(),
        held_reservations: 0,
        held_mib: 0,
        budget_mib: budget.mib,
        max_reservations: budget.volumes,
        available_mib: host.available_mib,
        blocked_by: Vec::new(),
        reservations: Vec::new(),
    };
    if !store::root_exists(root)? {
        admission(&mut status);
        return Ok(status);
    }
    let boot = disk.boot_id(deadline)?;
    let now = SystemTime::now();
    let mut booted_at = None;
    let mut readable = Vec::new();
    let mut unrecorded = Vec::new();
    let mut live_raws = HashSet::new();
    for dir in store::runs(root)? {
        let dir = dir?;
        match Reservation::read(&dir) {
            Record::Readable(state) => {
                let processes = Processes::observe(&dir, &state);
                let standing = standing(&state, &boot, processes, now);
                if matches!(standing, Standing::Live | Standing::Settling { .. })
                    && let Some(raw) = state.raw()
                {
                    live_raws.insert(raw.to_owned());
                }
                readable.push((dir, *state, processes, standing));
            }
            // A record can vanish between listing and reading: its run ended.
            Record::Missing if !dir.exists() => {}
            Record::Missing => unrecorded.push(dir),
            Record::Unreadable(detail)
                if unreadable_from_earlier_boot(
                    &dir,
                    *booted_at.get_or_insert_with(|| disk.booted_at(deadline).ok()),
                ) =>
            {
                status.reservations.push(Entry {
                    record: "unreadable",
                    standing: "other_boot",
                    disk: "gone",
                    next_run: "recovers",
                    detail: format!(
                        "{detail}; written before the last restart, and no RAM volume survives a restart, so the next run removes it"
                    ),
                    ..Entry::bare(dir)
                })
            }
            Record::Unreadable(detail) => status.reservations.push(Entry {
                record: "unreadable",
                mib: Some(MAX_SIZE_MIB),
                standing: "unknown",
                disk: "unknown",
                next_run: "cannot_recover",
                detail: format!(
                    "{detail}; counted as {MAX_SIZE_MIB} MiB in use and never touched. Update run-test-ramdisk; after a restart, the next run removes it"
                ),
                ..Entry::bare(dir)
            }),
        }
    }
    let survey = Survey {
        absence: Absence::observe(&readable, disk, deadline),
        live_raws: &live_raws,
        disk,
        deadline,
    };
    for (dir, state, processes, standing) in readable {
        status
            .reservations
            .push(describe(dir, &state, processes, standing, &survey));
    }
    if !unrecorded.is_empty() {
        let may_own = unrecorded_may_own_image(disk, &live_raws, deadline);
        for dir in unrecorded {
            status.reservations.push(describe_unrecorded(dir, &may_own));
        }
    }
    status
        .reservations
        .sort_by(|left, right| left.path.cmp(&right.path));
    admission(&mut status);
    Ok(status)
}

/// What status observes of the disks, shared by every reservation.
struct Survey<'a, D> {
    absence: Absence,
    live_raws: &'a HashSet<String>,
    disk: &'a D,
    deadline: Deadline,
}

/// Whether each abandoned reservation's raw device is gone, observed once
/// for all of them.
struct Absence(Result<HashMap<String, bool>, String>);

impl Absence {
    fn observe(
        readable: &[(PathBuf, Reservation, Processes, Standing)],
        disk: &impl DiskOps,
        deadline: Deadline,
    ) -> Self {
        let raws: Vec<&str> = readable
            .iter()
            .filter(|(_, _, _, standing)| *standing == Standing::Abandoned)
            .filter_map(|(_, state, _, _)| state.raw())
            .collect();
        if raws.is_empty() {
            return Self(Ok(HashMap::new()));
        }
        Self(disk.raws_absent(&raws, deadline).map(|absent| {
            raws.iter()
                .map(|raw| (*raw).to_owned())
                .zip(absent)
                .collect()
        }))
    }

    fn of(&self, raw: &str) -> Result<bool, String> {
        match &self.0 {
            Ok(absent) => absent
                .get(raw)
                .copied()
                .ok_or_else(|| format!("{raw} was not observed")),
            Err(error) => Err(error.clone()),
        }
    }
}

impl Entry {
    fn bare(path: PathBuf) -> Self {
        Self {
            path,
            record: "readable",
            name: None,
            mib: None,
            stage: None,
            owner: None,
            callback: None,
            mutation_pending: false,
            standing: "unknown",
            settles_at: None,
            disk: "unknown",
            next_run: "keeps",
            detail: String::new(),
            change_in_flight: false,
            unclaimed_image: false,
        }
    }
}

/// A run directory without a record, given whether a RAM image may be its.
fn describe_unrecorded(path: PathBuf, may_own: &Result<bool, String>) -> Entry {
    let entry = Entry {
        record: "unrecorded",
        ..Entry::bare(path)
    };
    match may_own {
        Ok(false) => Entry {
            disk: "gone",
            next_run: "recovers",
            detail: "a run directory without a record, and no unclaimed RAM image exists; the next run removes it".into(),
            ..entry
        },
        Ok(true) => Entry {
            next_run: "cannot_recover",
            detail: "a run directory without a record, and a RAM image no live run records exists; it may be this run's, so it is never detached and new runs use SSD. Restart, or detach that image by hand after checking it".into(),
            unclaimed_image: true,
            ..entry
        },
        Err(error) => Entry {
            next_run: "cannot_recover",
            detail: format!("{error}; the next run observes it again"),
            ..entry
        },
    }
}

/// How far a run got, from its record alone.
pub(super) fn stage(state: &Reservation) -> &'static str {
    match (state.callback, &state.disk) {
        (Callback::Running { .. }, _) => "callback_running",
        (Callback::Launching, _) => "callback_starting",
        (Callback::Finished, _) => "releasing",
        (Callback::Idle, Disk::NotAttempted) => "reserved",
        (Callback::Idle, Disk::AttachAttempted) => "attaching",
        (Callback::Idle, Disk::Raw(_)) if state.mutation_pending => "creating_volume",
        (Callback::Idle, Disk::Raw(_)) => "attached",
        (Callback::Idle, Disk::Volume(_)) if state.mutation_pending => "mounting",
        (Callback::Idle, Disk::Volume(_)) => "volume_created",
        (Callback::Idle, Disk::Mounted(_)) if state.mutation_pending => "releasing",
        (Callback::Idle, Disk::Mounted(_)) => "mounted",
    }
}

fn describe(
    path: PathBuf,
    state: &Reservation,
    processes: Processes,
    standing: Standing,
    survey: &Survey<'_, impl DiskOps>,
) -> Entry {
    let mut entry = Entry {
        record: "readable",
        name: Some(state.name.clone()),
        mib: Some(state.mib),
        stage: Some(stage(state)),
        owner: Some(Proc {
            id: state.owner,
            alive: processes.owner_alive,
        }),
        callback: processes.callback_group.map(|id| Proc {
            id,
            alive: processes.callback_alive,
        }),
        mutation_pending: state.mutation_pending,
        change_in_flight: change_in_flight(state, standing),
        ..Entry::bare(path)
    };
    match standing {
        Standing::Live => {
            entry.standing = "live";
            entry.disk = "not_observed";
            entry.next_run = "keeps";
            entry.detail = if processes.owner_alive {
                "in use by a running run".into()
            } else {
                "its run exited but the callback's process group is still running; the volume stays until it exits".into()
            };
        }
        Standing::Settling { until } => {
            entry.standing = "settling";
            entry.settles_at = until.duration_since(UNIX_EPOCH).ok().map(|at| at.as_secs());
            entry.disk = "not_observed";
            entry.next_run = "recovers_after_settling";
            let left = until
                .duration_since(SystemTime::now())
                .unwrap_or_default()
                .as_secs();
            entry.detail = format!(
                "its run exited while {}; a run after {left} s observes the disk again and releases it",
                if state.mutation_pending {
                    "a disk change was in progress"
                } else {
                    "the callback was starting"
                }
            );
        }
        Standing::OtherBoot => {
            entry.standing = "other_boot";
            entry.disk = "gone";
            entry.next_run = "recovers";
            entry.detail = "written before the last restart; no RAM volume survives a restart, so the next run forgets it".into();
        }
        Standing::Abandoned => {
            entry.standing = "abandoned";
            let (observed, next_run, detail) = abandoned(&entry.path, state, survey);
            entry.disk = observed;
            entry.next_run = next_run;
            entry.detail = detail;
        }
    }
    entry
}

/// What the next run's recovery would find, observed without changing it.
fn abandoned(
    run_dir: &Path,
    state: &Reservation,
    survey: &Survey<'_, impl DiskOps>,
) -> (&'static str, &'static str, String) {
    let Survey {
        absence,
        live_raws,
        disk,
        deadline,
    } = survey;
    let deadline = *deadline;
    let unknown = |error: String| {
        (
            "unknown",
            "cannot_recover",
            format!("{error}; the next run observes it again"),
        )
    };
    let attached = |volume: &Volume| match disk.observe_unused_volume(
        volume,
        &run_dir.join("mount"),
        deadline,
    ) {
        Ok(()) => (
            "present",
            "recovers",
            format!(
                "{} appears unused; the next run verifies it again before detaching",
                volume.raw
            ),
        ),
        Err(error) => (
            "present",
            "cannot_recover",
            format!(
                "{error}; the next run checks whether {} can be detached",
                volume.raw
            ),
        ),
    };
    match &state.disk {
        Disk::NotAttempted => ("none", "recovers", "its run exited before attaching; the next run forgets it".into()),
        Disk::AttachAttempted => match disk.no_unclaimed_ram_image(live_raws, deadline) {
            Ok(true) => ("gone", "recovers", "its run exited while attaching and no unclaimed RAM image exists; the next run forgets it".into()),
            Ok(false) => ("unknown", "cannot_recover", "its run exited while attaching and a RAM image no live run records exists; it may be this run's, so it is never detached. Restart, or detach that image by hand".into()),
            Err(error) => unknown(error),
        },
        Disk::Raw(raw) => match absence.of(raw) {
            Ok(true) => ("gone", "recovers", format!("{raw} is gone; the next run forgets it")),
            Ok(false) => match disk.named_volume(raw, &state.name, deadline) {
                Ok(Some(volume)) => attached(&volume),
                Ok(None) => ("present", "cannot_recover", format!("{raw} is present without this run's APFS volume, so it cannot be bound to this run. Restart, or detach {raw} by hand after checking it")),
                Err(error) => unknown(error),
            },
            Err(error) => unknown(error),
        },
        Disk::Volume(volume) | Disk::Mounted(volume) => match absence.of(&volume.raw) {
            Ok(true) => ("gone", "recovers", format!("{} is gone; the next run forgets it", volume.raw)),
            Ok(false) => attached(volume),
            Err(error) => unknown(error),
        },
    }
}

/// Why a new run would use SSD after its own recovery.
fn admission(status: &mut Status) {
    let held: Vec<&Entry> = status
        .reservations
        .iter()
        .filter(|entry| {
            matches!(
                entry.next_run,
                "keeps" | "recovers_after_settling" | "cannot_recover"
            )
        })
        .collect();
    status.held_mib = held.iter().filter_map(|entry| entry.mib).sum();
    status.held_reservations = held.len() as u64;
    let mut blocked = Vec::new();
    if let Some(unrecorded) = held.iter().find(|entry| entry.unclaimed_image) {
        blocked.push(Block {
            code: Reason::PrepareFailed.code(),
            detail: format!(
                "{} has no record, and a RAM image no live run records may be its",
                unrecorded.path.display()
            ),
        });
    }
    if let Some(pending) = held.iter().find(|entry| entry.change_in_flight) {
        blocked.push(Block {
            code: Reason::ReservationPending.code(),
            detail: format!(
                "{} may still have a disk change in progress",
                pending.path.display()
            ),
        });
    }
    if status.held_reservations >= status.max_reservations {
        blocked.push(Block {
            code: Reason::ReservationLimit.code(),
            detail: format!(
                "{} of {} RAM reservations are held",
                status.held_reservations, status.max_reservations
            ),
        });
    }
    if status.held_mib >= status.budget_mib {
        blocked.push(Block {
            code: Reason::CapacityExceeded.code(),
            detail: format!(
                "{} MiB of the {} MiB budget is held",
                status.held_mib, status.budget_mib
            ),
        });
    }
    if status.held_mib >= status.available_mib {
        blocked.push(Block {
            code: Reason::MemoryPressure.code(),
            detail: format!("{} MiB of memory is free now", status.available_mib),
        });
    }
    status.blocked_by = blocked;
}

/// Print the status and return its exit code.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(in crate::test_ramdisk) fn report(root: &Path, disk: &impl DiskOps, json: bool) -> i32 {
    match collect(root, disk) {
        Ok(status) => {
            let text = if json {
                serde_json::to_string_pretty(&status).map(|text| text + "\n")
            } else {
                Ok(status.render())
            };
            match text {
                Ok(text) => {
                    print!("{text}");
                    status.exit_code()
                }
                Err(error) => {
                    eprintln!("run-test-ramdisk: status: {error}");
                    FAILED
                }
            }
        }
        Err(error) => {
            eprintln!("run-test-ramdisk: status: {error}");
            FAILED
        }
    }
}
