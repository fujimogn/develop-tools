//! Decisions over a reservation's life: admit, prepare, finish, recover.
//!
//! Verbs: a run *prepares* its volume and *finishes* after the callback.
//! *Release* confirms a reservation's disk is gone (detaching a confirmed,
//! unused volume first) and then *forgets* its record. *Recover* surveys
//! every reservation before a new one is admitted and releases those whose
//! owner is gone.

use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use super::store::{self, Callback, Disk, LOCK_WAIT, LockError, Record, Reservation};
use super::{Budget, CLEANUP, DiskOps, Host, Options, PrepareFailure, Ready, Reason};
use crate::test_ramdisk::deadline::Deadline;
use crate::test_ramdisk::{MAX_SIZE_MIB, note, process, timed};

pub(super) fn prepare(
    options: &Options,
    root: &Path,
    disk: &impl DiskOps,
    deadline: Deadline,
) -> Result<Ready, PrepareFailure> {
    let failed = |detail: String| PrepareFailure::Unavailable(Reason::PrepareFailed, detail);
    let lock =
        store::lock(root, deadline.cap(Instant::now() + LOCK_WAIT)).map_err(
            |error| match error {
                LockError::Busy(_) => PrepareFailure::Unavailable(
                    Reason::LockBusy,
                    "another run is preparing or releasing RAM storage".into(),
                ),
                LockError::Failed(detail) => failed(detail),
            },
        )?;
    let boot = disk.boot_id(deadline).map_err(failed)?;
    let inventory = recover(root, &boot, disk, deadline).map_err(failed)?;
    let host = disk.host(deadline).map_err(failed)?;
    let budget = Budget::of(host, disk.overrides().map_err(failed)?);
    admit(&inventory, options.size_mib, host, budget)
        .map_err(|(reason, detail)| PrepareFailure::Unavailable(reason, detail))?;
    if deadline.expired() || process::interruption().is_some() {
        return Err(failed("preparation expired before reservation".into()));
    }
    let (dir, mut state) = store::reserve(root, options, boot).map_err(failed)?;
    let mount = dir.join("mount");
    let created = prepare_volume(&dir, &mut state, &mount, options, disk, deadline);
    match created {
        Ok(()) => {
            drop(lock);
            Ok(Ready { dir, state })
        }
        Err(reason) => {
            match release_failed_preparation(&dir, &mut state, &inventory.live_raws, disk, deadline)
            {
                Ok(Release::Done) => Err(failed(reason)),
                Ok(Release::Kept(why)) => Err(PrepareFailure::Uncertain(format!(
                    "{}: {reason}; the reservation is kept: {why}",
                    dir.display()
                ))),
                Err(error) => Err(PrepareFailure::Uncertain(format!(
                    "{}: {reason}; the reservation is kept: {error}",
                    dir.display()
                ))),
            }
        }
    }
}

/// Whether a request of `size_mib` fits beside the surveyed reservations.
/// The error names the first limit it meets.
pub(super) fn admit(
    inventory: &Inventory,
    size_mib: u64,
    host: Host,
    budget: Budget,
) -> Result<(), (Reason, String)> {
    if let Some(unrecorded) = &inventory.unclaimed {
        return Err((Reason::PrepareFailed, unrecorded.clone()));
    }
    if let Some(pending) = inventory.pending.first() {
        return Err((
            Reason::ReservationPending,
            format!(
                "{} may still have a disk change in progress; new RAM volumes wait until it settles or is released. See `run-test-ramdisk status`",
                pending.display()
            ),
        ));
    }
    if inventory.count as u64 >= budget.volumes {
        return Err((
            Reason::ReservationLimit,
            format!(
                "{} of {} RAM reservations are held. See `run-test-ramdisk status`",
                inventory.count, budget.volumes
            ),
        ));
    }
    let requested = inventory.mib.saturating_add(size_mib);
    if requested > budget.mib {
        return Err((
            Reason::CapacityExceeded,
            format!(
                "{} MiB held + {size_mib} MiB requested exceeds this host's {} MiB budget",
                inventory.mib, budget.mib
            ),
        ));
    }
    if requested > host.available_mib {
        return Err((
            Reason::MemoryPressure,
            format!(
                "{requested} MiB of RAM volumes would exceed the {} MiB of memory free now",
                host.available_mib
            ),
        ));
    }
    Ok(())
}

fn prepare_volume(
    dir: &Path,
    state: &mut Reservation,
    mount: &Path,
    options: &Options,
    disk: &impl DiskOps,
    deadline: Deadline,
) -> Result<(), String> {
    std::fs::create_dir(mount).map_err(|error| error.to_string())?;
    state.update(dir, |state| state.disk = Disk::AttachAttempted)?;
    let raw = timed("attach", || {
        disk.attach(options.size_mib, deadline, &mut state.mark_mutation(dir))
    })?;
    state.update(dir, |state| state.disk = Disk::Raw(raw.clone()))?;
    let name = state.name.clone();
    let volume = timed("create-volume", || {
        disk.create_volume(&raw, &name, deadline, &mut state.mark_mutation(dir))
    })?;
    state.update(dir, |state| state.disk = Disk::Volume(volume.clone()))?;
    timed("mount", || {
        disk.mount(&volume, mount, deadline, &mut state.mark_mutation(dir))
    })?;
    std::fs::create_dir(mount.join("scratch")).map_err(|error| error.to_string())?;
    for name in &options.fixtures {
        std::fs::create_dir(mount.join(format!("fixture-{name}")))
            .map_err(|error| error.to_string())?;
    }
    state.update(dir, |state| state.disk = Disk::Mounted(volume))
}

/// Release the run's volume after its callback. `group_gone` says whether
/// the callback's process group was confirmed stopped.
pub(super) fn finish(
    root: &Path,
    ready: &mut Ready,
    disk: &impl DiskOps,
    group_gone: bool,
) -> bool {
    let deadline = Deadline::after(CLEANUP);
    let result: Result<(), String> = (|| {
        if !group_gone {
            return Err(match ready.state.callback {
                Callback::Running { group } => format!(
                    "the callback's process group {group} is not confirmed stopped; the volume stays until it exits. If it is a leftover, stop it with `kill -KILL -{group}`; a later run then releases the volume"
                ),
                _ => "the callback may have started but its process group is unknown; a later run releases the volume once it settles".into(),
            });
        }
        let _lock = store::lock(root, deadline).map_err(|error| match error {
            LockError::Busy(_) => {
                "another run held the RAM lock past the cleanup deadline; a later run releases the volume".to_owned()
            }
            LockError::Failed(detail) => detail,
        })?;
        ready
            .state
            .update(&ready.dir, |state| state.callback = Callback::Finished)?;
        match release(
            &ready.dir,
            &mut ready.state,
            &HashSet::new(),
            disk,
            deadline,
        )? {
            Release::Done => Ok(()),
            Release::Kept(why) => Err(format!("{why}; a later run releases the volume")),
        }
    })();
    if let Err(error) = &result {
        note(
            Reason::CleanupDeferred,
            &format!(
                "{}: {error}. See `run-test-ramdisk status`",
                ready.dir.display()
            ),
        );
    }
    result.is_ok()
}

/// The reservations that stay after a recovery, which a new one joins.
#[derive(Default)]
pub(super) struct Inventory {
    pub(super) mib: u64,
    pub(super) count: usize,
    /// Reservations whose disk change may still be in flight.
    pub(super) pending: Vec<PathBuf>,
    pub(super) live_raws: HashSet<String>,
    /// Why new RAM volumes wait: a run directory without a record may own a
    /// RAM image that no live run records.
    pub(super) unclaimed: Option<String>,
}

impl Inventory {
    /// Count a reservation that stays. `pending` says whether a disk change
    /// of it may still be in flight.
    fn hold(&mut self, dir: &Path, state: &Reservation, pending: bool) {
        self.mib = self.mib.saturating_add(state.mib);
        self.count += 1;
        if pending {
            self.pending.push(dir.to_owned());
        }
    }
}

/// Whether the disk change `state` records may still be in flight, so new
/// RAM volumes wait for it. An abandoned reservation's change has settled
/// (its release observes the disk again), and no change survives a restart.
/// Status and recovery both judge it here.
pub(super) fn change_in_flight(state: &Reservation, standing: Standing) -> bool {
    state.mutation_pending && matches!(standing, Standing::Live | Standing::Settling { .. })
}

/// Whether the unreadable record in `dir` was last written before this host
/// booted. No RAM volume survives a restart, so the next run forgets it
/// without reading it. Status and recovery both judge it here.
pub(super) fn unreadable_from_earlier_boot(dir: &Path, booted_at: Option<SystemTime>) -> bool {
    booted_at
        .zip(store::record_written(dir))
        .is_some_and(|(booted_at, written)| written < booted_at)
}

/// Whether a run directory without a record may own a RAM image: its run
/// may have attached one before the record was lost, and nothing binds the
/// image to it. True while any RAM image is not one of `live_raws`. Status
/// and recovery both judge it here.
pub(super) fn unrecorded_may_own_image(
    disk: &impl DiskOps,
    live_raws: &HashSet<String>,
    deadline: Deadline,
) -> Result<bool, String> {
    disk.no_unclaimed_ram_image(live_raws, deadline)
        .map(|none| !none)
}

/// The outcome of a release that did not fail.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Release {
    Done,
    /// Kept for a later attempt, and why.
    Kept(&'static str),
}

/// How long a record must stay unchanged after its owner died before a
/// reaper acts on a disk change or callback launch the owner left in flight.
/// A killed hdiutil or diskutil may have handed the change to an OS service.
pub(super) const SETTLE: Duration = Duration::from_secs(60);

/// Where a readable reservation stands for the next run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Standing {
    /// Written in an earlier boot. No RAM volume survives a restart.
    OtherBoot,
    /// Its owner or its callback is running.
    Live,
    /// The owner died while a disk change or the callback's launch may
    /// still be completing. Counted as live until `until`.
    Settling { until: SystemTime },
    /// The owner and callback are gone. The next run observes the disk and
    /// releases the reservation once it confirms the disk is gone.
    Abandoned,
}

/// What was observed about a reservation's processes.
#[derive(Debug, Clone, Copy)]
pub(super) struct Processes {
    pub(super) owner_alive: bool,
    /// The callback's group: recorded, or written by the callback at launch.
    pub(super) callback_group: Option<u32>,
    pub(super) callback_alive: bool,
}

impl Processes {
    pub(super) fn observe(dir: &Path, state: &Reservation) -> Self {
        let callback_group = match state.callback {
            Callback::Running { group } => Some(group),
            // A launch file that cannot be read gives no group; the launch
            // then settles like an unrecorded one.
            Callback::Launching => store::launched_group(dir).ok().flatten(),
            Callback::Idle | Callback::Finished => None,
        };
        Self {
            owner_alive: !process_gone(state.owner)
                && same_owner(
                    state.owner_started_us,
                    store::process_started_us(state.owner),
                ),
            callback_group,
            callback_alive: callback_group.is_some_and(|group| !process::group_gone(group)),
        }
    }
}

/// Pure: where `state` stands, given its processes and the time.
pub(super) fn standing(
    state: &Reservation,
    boot: &str,
    processes: Processes,
    now: SystemTime,
) -> Standing {
    if state.boot != boot {
        return Standing::OtherBoot;
    }
    if processes.owner_alive || processes.callback_alive {
        return Standing::Live;
    }
    let unsettled = state.mutation_pending
        || (state.callback == Callback::Launching && processes.callback_group.is_none());
    let until = state.written + SETTLE;
    if unsettled && now < until {
        Standing::Settling { until }
    } else {
        Standing::Abandoned
    }
}

/// Survey every reservation, forget those from another boot and release
/// those whose owner is gone. All callers hold the shared lock across the
/// survey and any disk change.
pub(super) fn recover(
    root: &Path,
    boot: &str,
    disk: &impl DiskOps,
    deadline: Deadline,
) -> Result<Inventory, String> {
    let mut inventory = Inventory::default();
    let mut abandoned = Vec::new();
    let mut unrecorded = Vec::new();
    let now = SystemTime::now();
    // Read once, and only when an unreadable record needs it.
    let mut booted_at = None;
    for dir in store::runs(root)? {
        if deadline.expired() {
            return Err("reservation survey deadline expired".into());
        }
        let dir = dir?;
        let state = match Reservation::read(&dir) {
            Record::Readable(state) => *state,
            // The temporary directory can outlive its reservation record.
            Record::Missing => {
                unrecorded.push(dir);
                continue;
            }
            // Possibly a newer build's live run: count it at the largest
            // size and never touch its disk.
            Record::Unreadable(detail) => {
                let booted_at = *booted_at.get_or_insert_with(|| disk.booted_at(deadline).ok());
                if unreadable_from_earlier_boot(&dir, booted_at) {
                    match store::forget(&dir) {
                        Ok(()) => continue,
                        Err(error) => note(Reason::RecoveryFailed, &error),
                    }
                }
                note(
                    Reason::ReservationUnreadable,
                    &format!("{detail}; counted as {MAX_SIZE_MIB} MiB in use and left untouched"),
                );
                inventory.mib = inventory.mib.saturating_add(MAX_SIZE_MIB);
                inventory.count += 1;
                continue;
            }
        };
        match standing(&state, boot, Processes::observe(&dir, &state), now) {
            Standing::OtherBoot => {
                if let Err(error) = store::forget(&dir) {
                    note(Reason::RecoveryFailed, &error);
                    inventory.hold(&dir, &state, false);
                }
            }
            standing @ (Standing::Live | Standing::Settling { .. }) => {
                if let Some(raw) = state.raw() {
                    inventory.live_raws.insert(raw.to_owned());
                }
                inventory.hold(&dir, &state, change_in_flight(&state, standing));
            }
            Standing::Abandoned => abandoned.push((dir, state)),
        }
    }
    for (dir, mut state) in abandoned {
        if deadline.expired() {
            return Err("reservation recovery deadline expired".into());
        }
        match release_abandoned(&dir, &mut state, &inventory.live_raws, disk, deadline) {
            Ok(Release::Done) => {
                note(
                    Reason::ReservationRecovered,
                    &format!(
                        "{}: released {} MiB left by process {}",
                        dir.display(),
                        state.mib,
                        state.owner
                    ),
                );
                continue;
            }
            Ok(Release::Kept(why)) => note(
                Reason::ReservationRetained,
                &format!(
                    "{}: {why}; it holds {} MiB until a later run confirms its disk is gone. See `run-test-ramdisk status`",
                    dir.display(),
                    state.mib
                ),
            ),
            Err(error) => note(
                Reason::RecoveryFailed,
                &format!("{}: {error}", dir.display()),
            ),
        }
        // The release cleared the owner's old mark; a change it began
        // itself and could not confirm ended is still in flight.
        let pending = state.mutation_pending;
        inventory.hold(&dir, &state, pending);
    }
    if unrecorded.is_empty() {
        return Ok(inventory);
    }
    // Only the unrecorded runs are kept when an image may be theirs: the
    // other reservations are already recovered.
    let kept = match unrecorded_may_own_image(disk, &inventory.live_raws, deadline) {
        Ok(false) => {
            for dir in unrecorded {
                if deadline.expired() {
                    return Err("unrecorded reservation recovery deadline expired".into());
                }
                if let Err(error) = store::forget(&dir) {
                    note(Reason::RecoveryFailed, &error);
                }
            }
            return Ok(inventory);
        }
        Ok(true) => "a RAM image that no live run records exists and may be its run's".to_owned(),
        Err(error) => error,
    };
    for dir in &unrecorded {
        note(
            Reason::ReservationRetained,
            &format!(
                "{}: a run directory without a record is kept: {kept}. See `run-test-ramdisk status`",
                dir.display()
            ),
        );
        inventory.count += 1;
    }
    inventory.unclaimed = Some(format!(
        "{}: a run directory without a record is kept: {kept}; new RAM volumes wait until no unclaimed RAM image exists. See `run-test-ramdisk status`",
        unrecorded[0].display()
    ));
    Ok(inventory)
}

/// Release an abandoned reservation from fresh observations. A change its
/// owner left in flight has settled, so the record's pending marks no longer
/// stop the release: the disk itself is observed again.
fn release_abandoned(
    dir: &Path,
    state: &mut Reservation,
    live_raws: &HashSet<String>,
    disk: &impl DiskOps,
    deadline: Deadline,
) -> Result<Release, String> {
    state.mutation_pending = false;
    state.callback = Callback::Finished;
    if let Disk::Raw(raw) = state.disk.clone()
        && !disk.raw_absent(&raw, deadline)?
    {
        // The owner died between creating the APFS volume and recording it.
        // Only the run's unique volume name binds the device to this run.
        let Some(volume) = disk.named_volume(&raw, &state.name, deadline)? else {
            return Ok(Release::Kept(
                "its RAM device is present without this run's APFS volume, so it cannot be bound to this run",
            ));
        };
        state.update(dir, |state| state.disk = Disk::Volume(volume))?;
    }
    release(dir, state, live_raws, disk, deadline)
}

/// Undo a preparation that failed. The preparing run still holds the lock,
/// so a bare RAM image it attached is still its own.
fn release_failed_preparation(
    dir: &Path,
    state: &mut Reservation,
    live_raws: &HashSet<String>,
    disk: &impl DiskOps,
    deadline: Deadline,
) -> Result<Release, String> {
    // A later run cannot identify a reused raw device without a recorded
    // volume identity: detach it now.
    if !state.mutation_pending
        && let Disk::Raw(raw) = state.disk.clone()
    {
        if live_raws.contains(&raw) {
            return Ok(Release::Kept("its raw device is recorded by a live run"));
        }
        disk.detach_raw(&raw, deadline, &mut state.mark_mutation(dir))?;
        store::forget(dir)?;
        return Ok(Release::Done);
    }
    release(dir, state, live_raws, disk, deadline)
}

/// Release the reservation once its disk is confirmed gone, detaching a
/// confirmed and unused volume first.
pub(super) fn release(
    dir: &Path,
    state: &mut Reservation,
    live_raws: &HashSet<String>,
    disk: &impl DiskOps,
    deadline: Deadline,
) -> Result<Release, String> {
    if state.mutation_pending {
        return Ok(Release::Kept("a disk change may still be in progress"));
    }
    if state.callback == Callback::Launching {
        return Ok(Release::Kept("the callback may still be starting"));
    }
    let gone = match state.disk.clone() {
        Disk::NotAttempted => true,
        Disk::AttachAttempted => disk.no_unclaimed_ram_image(live_raws, deadline)?,
        Disk::Raw(raw) => disk.raw_absent(&raw, deadline)?,
        Disk::Volume(volume) | Disk::Mounted(volume) => {
            let mount = dir.join("mount");
            disk.release_volume(&volume, &mount, deadline, &mut state.mark_mutation(dir))?
        }
    };
    if !gone {
        return Ok(Release::Kept(match state.disk {
            Disk::AttachAttempted => "a RAM image that no live run records may be this run's",
            _ => "its RAM device or a device derived from it is still present",
        }));
    }
    store::forget(dir)?;
    Ok(Release::Done)
}

fn process_gone(pid: u32) -> bool {
    (unsafe { libc::kill(pid as i32, 0) == -1 })
        && io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
}

/// Whether the live process at a recorded owner's PID is that owner: its
/// start matches the recorded one. Without either start, the PID decides.
pub(super) fn same_owner(recorded: Option<u64>, observed: Option<u64>) -> bool {
    match (recorded, observed) {
        (Some(recorded), Some(observed)) => recorded == observed,
        _ => true,
    }
}
