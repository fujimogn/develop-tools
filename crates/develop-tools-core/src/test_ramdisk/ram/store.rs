//! Reservation records, the shared lock and the private state root.
//!
//! Nothing here decides what to do with a reservation; see `lifecycle`.

use serde::{Deserialize, Serialize};
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use super::Volume;
use crate::test_ramdisk::deadline::Deadline;
use crate::test_ramdisk::{MAX_SIZE_MIB, Options, process};

/// Longest wait for the shared lock: from the start of preparation, or from
/// a cancellation signal during cleanup.
pub(super) const LOCK_WAIT: Duration = Duration::from_secs(2);
const POLL: Duration = Duration::from_millis(10);
const STATE: &str = "reservation.json";
const NEXT_STATE: &str = "reservation.next";
/// The callback writes its process group here before exec, so a reaper can
/// find it if the supervisor died before recording `Callback::Running`.
const LAUNCHED: &str = "callback.group";
const RUN_PREFIX: &str = "ramdisk-";
/// The record format this build writes. A record without `version` is the
/// first format, which this build still reads.
pub(super) const RECORD_VERSION: u64 = 2;
const MAX_RECORD_BYTES: u64 = 64 * 1024;

/// How far preparation got with this run's disk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Disk {
    NotAttempted,
    /// An attach may have created a RAM image whose device is not recorded.
    AttachAttempted,
    Raw(String),
    /// The run's APFS volume exists; it may be mounting.
    Volume(Volume),
    /// The volume is mounted with the scratch and fixture directories.
    Mounted(Volume),
}

/// The callback this run started on the RAM volume.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Callback {
    Idle,
    /// Spawning: the callback may exist, but its group is not recorded yet.
    Launching,
    Running {
        group: u32,
    },
    /// The callback ended and its group is gone: the volume is being released.
    Finished,
}

/// One run's claim on RAM. `mutation_pending` is set while a disk command
/// that changes the disk may still be in flight.
#[derive(Clone, Debug)]
pub(super) struct Reservation {
    pub(super) name: String,
    pub(super) boot: String,
    pub(super) owner: u32,
    /// When the owner started, in microseconds since the Unix epoch, so a
    /// process that reused its PID is not taken for it. None in a first
    /// format record or where the start cannot be read (Linux).
    pub(super) owner_started_us: Option<u64>,
    pub(super) mib: u64,
    pub(super) disk: Disk,
    pub(super) callback: Callback,
    pub(super) mutation_pending: bool,
    /// When the record was last written (its file time). Not stored.
    pub(super) written: SystemTime,
}

/// What a run directory holds.
#[derive(Debug)]
pub(super) enum Record {
    /// The directory outlived its record (a cleaner removed the file).
    Missing,
    Readable(Box<Reservation>),
    /// Corrupt, invalid or written by a newer format. Never acted on.
    Unreadable(String),
}

impl Reservation {
    pub(super) fn raw(&self) -> Option<&str> {
        match &self.disk {
            Disk::Raw(raw) => Some(raw),
            Disk::Volume(volume) | Disk::Mounted(volume) => Some(&volume.raw),
            Disk::NotAttempted | Disk::AttachAttempted => None,
        }
    }

    pub(super) fn update(
        &mut self,
        dir: &Path,
        change: impl FnOnce(&mut Self),
    ) -> Result<(), String> {
        let mut next = self.clone();
        change(&mut next);
        next.written = SystemTime::now();
        next.write(dir)?;
        *self = next;
        Ok(())
    }

    pub(super) fn mark_mutation<'a>(
        &'a mut self,
        dir: &'a Path,
    ) -> impl FnMut(bool) -> Result<(), String> + 'a {
        move |pending| self.update(dir, |state| state.mutation_pending = pending)
    }

    /// Replace the record atomically: a reader sees the previous or the next
    /// record, never a partial one.
    fn write(&self, dir: &Path) -> Result<(), String> {
        let next = dir.join(NEXT_STATE);
        let state = dir.join(STATE);
        // A failed writer can only leave a scratch record inside this private run.
        remove_file(&next)?;
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&next)
            .map_err(|error| at(&next, error))?;
        let bytes = serde_json::to_vec(&RecordV2::from(self)).map_err(|error| at(&next, error))?;
        file.write_all(&bytes).map_err(|error| at(&next, error))?;
        fs::rename(&next, &state).map_err(|error| at(&state, error))
    }

    pub(super) fn read(dir: &Path) -> Record {
        match Self::read_checked(dir) {
            Ok(Some(state)) => Record::Readable(Box::new(state)),
            Ok(None) => Record::Missing,
            Err(error) => Record::Unreadable(error),
        }
    }

    fn read_checked(dir: &Path) -> Result<Option<Self>, String> {
        verify_directory(dir)?;
        let path = dir.join(STATE);
        let file = match OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&path)
        {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(at(&path, error)),
        };
        let written = verify_file(&file, &path)?;
        let mut bytes = Vec::new();
        file.take(MAX_RECORD_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| at(&path, error))?;
        if bytes.len() as u64 > MAX_RECORD_BYTES {
            return Err(at(&path, "reservation record too large"));
        }
        let value: serde_json::Value =
            serde_json::from_slice(&bytes).map_err(|error| at(&path, error))?;
        let mut state = match value.get("version") {
            None => serde_json::from_value::<RecordV1>(value)
                .map_err(|error| error.to_string())
                .and_then(|record| Self::try_from(record).map_err(str::to_owned)),
            Some(version) if version.as_u64() == Some(RECORD_VERSION) => {
                serde_json::from_value::<RecordV2>(value)
                    .map(Self::from)
                    .map_err(|error| error.to_string())
            }
            Some(version) => {
                return Err(at(
                    &path,
                    format!("reservation record version {version} is not supported by this build"),
                ));
            }
        }
        .map_err(|error| at(&path, error))?;
        let valid_pid = |pid: u32| pid != 0 && pid <= i32::MAX as u32;
        if dir.file_name().and_then(|name| name.to_str()) != Some(&state.name)
            || !valid_pid(state.owner)
            || matches!(state.callback, Callback::Running { group } if !valid_pid(group))
            || !(1..=MAX_SIZE_MIB).contains(&state.mib)
            || state.boot.is_empty()
        {
            return Err(at(&path, "invalid reservation"));
        }
        state.written = written;
        Ok(Some(state))
    }
}

/// The record format `RECORD_VERSION`.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RecordV2 {
    version: u64,
    name: String,
    boot: String,
    owner: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    owner_started_us: Option<u64>,
    mib: u64,
    disk: DiskRecord,
    callback: CallbackRecord,
    mutation_pending: bool,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
enum DiskRecord {
    NotAttempted,
    AttachAttempted,
    Raw {
        raw: String,
    },
    Volume {
        raw: String,
        container: String,
        device: String,
        uuid: String,
    },
    Mounted {
        raw: String,
        container: String,
        device: String,
        uuid: String,
    },
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
enum CallbackRecord {
    Idle,
    Launching,
    Running { group: u32 },
    Finished,
}

impl From<&Reservation> for RecordV2 {
    fn from(state: &Reservation) -> Self {
        Self {
            version: RECORD_VERSION,
            name: state.name.clone(),
            boot: state.boot.clone(),
            owner: state.owner,
            owner_started_us: state.owner_started_us,
            mib: state.mib,
            disk: match &state.disk {
                Disk::NotAttempted => DiskRecord::NotAttempted,
                Disk::AttachAttempted => DiskRecord::AttachAttempted,
                Disk::Raw(raw) => DiskRecord::Raw { raw: raw.clone() },
                Disk::Volume(volume) => DiskRecord::Volume {
                    raw: volume.raw.clone(),
                    container: volume.container.clone(),
                    device: volume.device.clone(),
                    uuid: volume.uuid.clone(),
                },
                Disk::Mounted(volume) => DiskRecord::Mounted {
                    raw: volume.raw.clone(),
                    container: volume.container.clone(),
                    device: volume.device.clone(),
                    uuid: volume.uuid.clone(),
                },
            },
            callback: match state.callback {
                Callback::Idle => CallbackRecord::Idle,
                Callback::Launching => CallbackRecord::Launching,
                Callback::Running { group } => CallbackRecord::Running { group },
                Callback::Finished => CallbackRecord::Finished,
            },
            mutation_pending: state.mutation_pending,
        }
    }
}

impl From<RecordV2> for Reservation {
    fn from(record: RecordV2) -> Self {
        let disk = match record.disk {
            DiskRecord::NotAttempted => Disk::NotAttempted,
            DiskRecord::AttachAttempted => Disk::AttachAttempted,
            DiskRecord::Raw { raw } => Disk::Raw(raw),
            DiskRecord::Volume {
                raw,
                container,
                device,
                uuid,
            } => Disk::Volume(Volume {
                raw,
                container,
                device,
                uuid,
                name: record.name.clone(),
            }),
            DiskRecord::Mounted {
                raw,
                container,
                device,
                uuid,
            } => Disk::Mounted(Volume {
                raw,
                container,
                device,
                uuid,
                name: record.name.clone(),
            }),
        };
        Self {
            name: record.name,
            boot: record.boot,
            owner: record.owner,
            owner_started_us: record.owner_started_us,
            mib: record.mib,
            disk,
            callback: match record.callback {
                CallbackRecord::Idle => Callback::Idle,
                CallbackRecord::Launching => Callback::Launching,
                CallbackRecord::Running { group } => Callback::Running { group },
                CallbackRecord::Finished => Callback::Finished,
            },
            mutation_pending: record.mutation_pending,
            written: UNIX_EPOCH,
        }
    }
}

/// The first, unversioned format (v0.6.36 and earlier). Read only, so a
/// reservation left by an older build is still recovered.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RecordV1 {
    name: String,
    boot: String,
    owner: u32,
    mib: u64,
    payload_group: Option<u32>,
    launch_pending: bool,
    attach_attempted: bool,
    mutation_pending: bool,
    raw: Option<String>,
    volume: Option<VolumeV1>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct VolumeV1 {
    raw: String,
    container: String,
    device: String,
    uuid: String,
    name: String,
}

impl TryFrom<RecordV1> for Reservation {
    type Error = &'static str;

    fn try_from(record: RecordV1) -> Result<Self, Self::Error> {
        let disk = match (record.volume, record.raw) {
            // The first format repeated the raw device and the name inside
            // the volume. A disagreement is corrupt: never trust either copy.
            (Some(volume), Some(raw)) if volume.raw == raw && volume.name == record.name => {
                Disk::Volume(Volume {
                    raw,
                    container: volume.container,
                    device: volume.device,
                    uuid: volume.uuid,
                    name: volume.name,
                })
            }
            (Some(_), _) => {
                return Err("the recorded volume disagrees with its raw device or name");
            }
            (None, Some(raw)) => Disk::Raw(raw),
            (None, None) if record.attach_attempted => Disk::AttachAttempted,
            (None, None) => Disk::NotAttempted,
        };
        Ok(Self {
            name: record.name,
            boot: record.boot,
            owner: record.owner,
            owner_started_us: None,
            mib: record.mib,
            disk,
            callback: match (record.payload_group, record.launch_pending) {
                (Some(group), _) => Callback::Running { group },
                (None, true) => Callback::Launching,
                (None, false) => Callback::Idle,
            },
            mutation_pending: record.mutation_pending,
            written: UNIX_EPOCH,
        })
    }
}

#[derive(Debug)]
pub(super) enum LockError {
    /// Another run held the lock until the deadline.
    Busy(PathBuf),
    Failed(String),
}

impl std::fmt::Display for LockError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Busy(path) => write!(
                formatter,
                "{}: shared lock deadline expired",
                path.display()
            ),
            Self::Failed(detail) => formatter.write_str(detail),
        }
    }
}

impl From<String> for LockError {
    fn from(detail: String) -> Self {
        Self::Failed(detail)
    }
}

/// Take the account's shared lock by `deadline`. After a cancellation
/// signal, wait at most [`LOCK_WAIT`] more.
pub(super) fn lock(root: &Path, deadline: Deadline) -> Result<File, LockError> {
    let began = Instant::now();
    let limit = || {
        let limit = deadline.at();
        process::interruption_started()
            .map_or(limit, |signal| limit.min(began.max(signal) + LOCK_WAIT))
    };
    match DirBuilder::new().mode(0o700).create(root) {
        Ok(()) => (),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
        Err(error) => return Err(at(root, error).into()),
    }
    verify_directory(root)?;
    let path = root.join("reap.lock");
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(&path)
        .map_err(|error| at(&path, error))?;
    verify_file(&file, &path)?;
    loop {
        let limit = limit();
        if Instant::now() >= limit {
            return Err(LockError::Busy(path));
        }
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
            return Ok(file);
        }
        let error = io::Error::last_os_error();
        if !matches!(
            error.kind(),
            io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
        ) {
            return Err(at(&path, error).into());
        }
        std::thread::sleep(POLL.min(limit.saturating_duration_since(Instant::now())));
    }
}

pub(super) fn reserve(
    root: &Path,
    options: &Options,
    boot: String,
) -> Result<(PathBuf, Reservation), String> {
    let owner = std::process::id();
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| error.to_string())?
        .as_nanos();
    let name = format!(
        "{RUN_PREFIX}{}-{}-{owner}-{nonce:x}",
        options.repository, options.check
    );
    let dir = root.join(&name);
    DirBuilder::new()
        .mode(0o700)
        .create(&dir)
        .map_err(|error| at(&dir, error))?;
    let state = Reservation {
        name,
        boot,
        owner,
        owner_started_us: process_started_us(owner),
        mib: options.size_mib,
        disk: Disk::NotAttempted,
        callback: Callback::Idle,
        mutation_pending: false,
        written: SystemTime::now(),
    };
    state.write(&dir)?;
    Ok((dir, state))
}

/// When process `pid` started, in microseconds since the Unix epoch, read
/// from the kernel. None when it cannot be read.
#[cfg(target_os = "macos")]
pub(super) fn process_started_us(pid: u32) -> Option<u64> {
    let pid = i32::try_from(pid).ok()?;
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
    info.pbi_start_tvsec
        .checked_mul(1_000_000)?
        .checked_add(info.pbi_start_tvusec)
}

/// Linux has no RAM volumes; the PID alone identifies an owner there.
#[cfg(not(target_os = "macos"))]
pub(super) fn process_started_us(_: u32) -> Option<u64> {
    None
}

/// When the record in `dir` was last written, read without parsing it.
/// None unless `dir` is this account's private run directory and the record
/// is this account's regular file.
pub(super) fn record_written(dir: &Path) -> Option<SystemTime> {
    verify_directory(dir).ok()?;
    let meta = fs::symlink_metadata(dir.join(STATE)).ok()?;
    (meta.is_file() && meta.uid() == unsafe { libc::geteuid() })
        .then(|| meta.modified().ok())
        .flatten()
}

/// Whether the private root exists, without creating it. A root that is not
/// this account's private directory is an error.
pub(super) fn root_exists(root: &Path) -> Result<bool, String> {
    match fs::symlink_metadata(root) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        _ => verify_directory(root).map(|()| true),
    }
}

pub(super) fn runs(root: &Path) -> Result<impl Iterator<Item = Result<PathBuf, String>>, String> {
    let entries = root.read_dir().map_err(|error| at(root, error))?;
    Ok(entries.filter_map(move |entry| match entry {
        Ok(entry) if entry.file_name().to_string_lossy().starts_with(RUN_PREFIX) => {
            Some(Ok(entry.path()))
        }
        Ok(_) => None,
        Err(error) => Some(Err(at(root, error))),
    }))
}

/// An empty launch file for the callback to fill. Its descriptor closes on
/// exec, so the callback never keeps it.
pub(super) fn launch_file(dir: &Path) -> Result<File, String> {
    let path = dir.join(LAUNCHED);
    remove_file(&path)?;
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .map_err(|error| at(&path, error))
}

/// The process group a callback wrote into the launch file, if any.
pub(super) fn launched_group(dir: &Path) -> Result<Option<u32>, String> {
    let path = dir.join(LAUNCHED);
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(&path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(at(&path, error)),
    };
    verify_file(&file, &path)?;
    let mut text = String::new();
    file.take(32)
        .read_to_string(&mut text)
        .map_err(|error| at(&path, error))?;
    if text.is_empty() {
        return Ok(None);
    }
    text.trim_end()
        .parse::<u32>()
        .ok()
        .filter(|group| *group > 1 && *group <= i32::MAX as u32)
        .map(Some)
        .ok_or_else(|| at(&path, "invalid callback process group"))
}

/// Remove a run's record, its launch file and its empty mount directory.
pub(super) fn forget(dir: &Path) -> Result<(), String> {
    remove_dir(&dir.join("mount"))?;
    remove_file(&dir.join(LAUNCHED))?;
    remove_file(&dir.join(NEXT_STATE))?;
    remove_file(&dir.join(STATE))?;
    remove_dir(dir)
}

fn verify_directory(path: &Path) -> Result<(), String> {
    let meta = fs::symlink_metadata(path).map_err(|error| at(path, error))?;
    if meta.is_dir() && meta.uid() == unsafe { libc::geteuid() } && meta.mode() & 0o777 == 0o700 {
        Ok(())
    } else {
        Err(at(
            path,
            "expected a private directory owned by this account",
        ))
    }
}

fn verify_file(file: &File, path: &Path) -> Result<SystemTime, String> {
    let meta = file.metadata().map_err(|error| at(path, error))?;
    if meta.is_file()
        && meta.uid() == unsafe { libc::geteuid() }
        && meta.mode() & 0o777 == 0o600
        // 0: the writer replaced the record after this reader opened it. The
        // open file is still the complete previous record.
        && meta.nlink() <= 1
    {
        meta.modified().map_err(|error| at(path, error))
    } else {
        Err(at(path, "expected a private file owned by this account"))
    }
}

fn remove_dir(path: &Path) -> Result<(), String> {
    ignore_missing(path, fs::remove_dir(path))
}

fn remove_file(path: &Path) -> Result<(), String> {
    ignore_missing(path, fs::remove_file(path))
}

fn ignore_missing(path: &Path, result: io::Result<()>) -> Result<(), String> {
    match result {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(at(path, error)),
    }
}

fn at(path: &Path, error: impl std::fmt::Display) -> String {
    format!("{}: {error}", path.display())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn private_run(root: &Path, name: &str) -> PathBuf {
        let dir = root.join(name);
        DirBuilder::new().mode(0o700).create(&dir).unwrap();
        dir
    }

    fn write_raw(dir: &Path, json: &str) {
        let path = dir.join(STATE);
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)
            .unwrap();
        file.write_all(json.as_bytes()).unwrap();
    }

    #[test]
    fn a_first_format_record_left_by_an_older_build_is_still_read() {
        let root = tempfile::tempdir().unwrap();
        let name = "ramdisk-develop-meta-stage-timing-30365-18f1b2673b8dd4e8";
        let dir = private_run(root.path(), name);
        // The record a v0.6.36 run left on book after a detach timeout.
        write_raw(
            &dir,
            &format!(
                r#"{{"name":"{name}","boot":"7c1743e3-f682-4b7a-a91a-88f1bf087d08","owner":30365,"mib":256,"payload_group":null,"launch_pending":false,"attach_attempted":true,"mutation_pending":true,"raw":"disk4","volume":{{"raw":"disk4","container":"disk5","device":"disk5s1","uuid":"B52E2A78-942E-45D7-BF05-A42FCDFEE3CA","name":"{name}"}}}}"#
            ),
        );
        let Record::Readable(state) = Reservation::read(&dir) else {
            panic!("the first format must stay readable");
        };
        assert_eq!(
            state.disk,
            Disk::Volume(Volume {
                raw: "disk4".into(),
                container: "disk5".into(),
                device: "disk5s1".into(),
                uuid: "B52E2A78-942E-45D7-BF05-A42FCDFEE3CA".into(),
                name: name.into(),
            })
        );
        assert_eq!(state.callback, Callback::Idle);
        assert!(state.mutation_pending);
    }

    #[test]
    fn a_first_format_record_whose_copies_disagree_is_unreadable() {
        let root = tempfile::tempdir().unwrap();
        let name = "ramdisk-demo-unit-1-1";
        let dir = private_run(root.path(), name);
        write_raw(
            &dir,
            &format!(
                r#"{{"name":"{name}","boot":"b","owner":1,"mib":1,"payload_group":null,"launch_pending":false,"attach_attempted":true,"mutation_pending":false,"raw":"disk4","volume":{{"raw":"disk9","container":"disk5","device":"disk5s1","uuid":"u","name":"{name}"}}}}"#
            ),
        );
        assert!(matches!(Reservation::read(&dir), Record::Unreadable(_)));
    }

    #[test]
    fn records_carry_their_format_version_and_state_names() {
        let root = tempfile::tempdir().unwrap();
        let options = Options::for_test("demo", "unit", 256, &["true"]);
        let (dir, mut state) = reserve(root.path(), &options, "boot".into()).unwrap();
        state
            .update(&dir, |state| {
                state.disk = Disk::Raw("disk7".into());
                state.callback = Callback::Running { group: 42 };
            })
            .unwrap();
        let json: serde_json::Value =
            serde_json::from_slice(&fs::read(dir.join(STATE)).unwrap()).unwrap();
        assert_eq!(json["version"], RECORD_VERSION);
        assert_eq!(
            json["disk"],
            serde_json::json!({"state": "raw", "raw": "disk7"})
        );
        assert_eq!(
            json["callback"],
            serde_json::json!({"state": "running", "group": 42})
        );
        let Record::Readable(read) = Reservation::read(&dir) else {
            panic!("a written record must read back");
        };
        assert_eq!(read.disk, state.disk);
        assert_eq!(read.callback, state.callback);
    }

    #[test]
    fn a_newer_format_is_unreadable_and_names_its_version() {
        let root = tempfile::tempdir().unwrap();
        let dir = private_run(root.path(), "ramdisk-demo-unit-1-1");
        write_raw(&dir, r#"{"version":3,"name":"ramdisk-demo-unit-1-1"}"#);
        let Record::Unreadable(reason) = Reservation::read(&dir) else {
            panic!("a newer format must not be read as this one");
        };
        assert!(reason.contains("version 3"), "{reason}");
    }

    #[test]
    fn a_reader_never_sees_a_partial_record_while_the_owner_rewrites_it() {
        let root = tempfile::tempdir().unwrap();
        let options = Options::for_test("demo", "unit", 256, &["true"]);
        let (dir, mut state) = reserve(root.path(), &options, "boot".into()).unwrap();
        let done = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|scope| {
            let reader = scope.spawn(|| {
                let mut reads = 0;
                while !done.load(std::sync::atomic::Ordering::Relaxed) {
                    match Reservation::read(&dir) {
                        Record::Readable(_) => reads += 1,
                        other => panic!("a reader saw {other:?} during a rewrite"),
                    }
                }
                reads
            });
            for serial in 0..500 {
                state
                    .update(&dir, |state| {
                        state.mutation_pending = serial % 2 == 0;
                        state.disk = Disk::Raw(format!("disk{serial}"));
                    })
                    .unwrap();
            }
            done.store(true, std::sync::atomic::Ordering::Relaxed);
            assert!(reader.join().unwrap() > 0);
        });
    }
}
