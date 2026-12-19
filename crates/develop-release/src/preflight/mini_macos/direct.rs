//! Retains recent direct receipts without changing Release evidence.
use super::{Record, State, lock_file, valid_sha, write_json};
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::Path;
use std::time::{Duration, SystemTime};

const RETENTION: Duration = Duration::from_secs(30 * 24 * 60 * 60);
const SWEEP_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);
const LAST_REMOVED_ID: &str = "last-removed-id";

pub(super) fn last_removed_id(directory: &Path) -> io::Result<u64> {
    match fs::read(directory.join(LAST_REMOVED_ID)) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(0),
        Err(error) => Err(error),
    }
}

pub(super) fn sweep(archive: &Path, repo: &str) -> io::Result<()> {
    let now = SystemTime::now();
    let Some(mut lock) = try_lock_file(&archive.join("direct-sweep.lock"))? else {
        return Ok(());
    };
    let metadata = lock.metadata()?;
    if metadata.len() > 0
        && !now
            .duration_since(metadata.modified()?)
            .is_ok_and(|age| age >= SWEEP_INTERVAL)
    {
        return Ok(());
    }
    for entry in fs::read_dir(archive)? {
        let entry = entry?;
        let name = entry.file_name();
        if let Some(sha) = name.to_str().filter(|sha| valid_sha(sha))
            && entry.file_type()?.is_dir()
        {
            let directory = entry.path().join("direct");
            if fs::symlink_metadata(&directory).is_ok_and(|info| info.is_dir()) {
                sweep_sha(&directory, repo, sha, now)?;
            }
        }
    }
    if metadata.len() == 0 {
        lock.write_all(b"1")?;
    }
    lock.set_modified(now)
}

fn sweep_sha(directory: &Path, repo: &str, sha: &str, now: SystemTime) -> io::Result<()> {
    let Some(_lock) = try_lock_file(&directory.join("check.lock"))? else {
        return Ok(());
    };
    let mut expired = Vec::new();
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(id) = name
            .to_str()
            .and_then(|name| name.strip_suffix(".json"))
            .and_then(|digits| {
                digits
                    .parse::<u64>()
                    .ok()
                    .filter(|id| *id > 0 && id.to_string() == digits)
            })
        else {
            continue;
        };
        let info = entry.metadata()?;
        if !info.is_file()
            || !now
                .duration_since(info.modified()?)
                .is_ok_and(|age| age >= RETENTION)
        {
            continue;
        }
        let record = serde_json::from_reader::<_, Record>(File::open(entry.path())?);
        if record.is_ok_and(|record| {
            record.state != State::Pending
                && record.repo == repo
                && record.sha == sha
                && record.attempt_id == Some(id)
                && record.github_run.is_none()
                && !record.runner.is_empty()
        }) {
            expired.push(id);
        }
    }
    let Some(highest) = expired.iter().copied().max() else {
        return Ok(());
    };
    // Persist the deletion list and retire its IDs before unlinking. A crash
    // before or during removal cannot cause a receipt ID to be reused.
    let mut inventory = tempfile::NamedTempFile::new_in(directory)?;
    serde_json::to_writer(inventory.as_file_mut(), &expired)?;
    inventory.as_file().sync_all()?;
    let previous = last_removed_id(directory)?;
    write_json(&directory.join(LAST_REMOVED_ID), &previous.max(highest))?;
    File::open(directory)?.sync_all()?;
    for id in expired {
        fs::remove_file(directory.join(format!("{id}.json")))?;
    }
    Ok(())
}

fn try_lock_file(path: &Path) -> io::Result<Option<File>> {
    match lock_file(path) {
        Ok(file) => Ok(Some(file)),
        Err(error) if error.kind() == io::ErrorKind::WouldBlock => Ok(None),
        Err(error) => Err(error),
    }
}
