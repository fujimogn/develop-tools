//! Disk observations read in this process from Darwin calls, without a child
//! process: the mount table, the volume mounted at a path, the disk device
//! nodes and two sysctl values.
//!
//! Each call reads what `/sbin/mount`, `diskutil info` and `diskutil list`
//! would print, from the same kernel state. [`super::disk_model`] judges it.

use super::disk_model::{Mount, MountedVolume};

#[cfg(target_os = "macos")]
pub(super) use imp::*;

#[cfg(not(target_os = "macos"))]
pub(super) use unsupported::*;

#[cfg(not(target_os = "macos"))]
mod unsupported {
    use super::{Mount, MountedVolume};
    use std::path::Path;

    const UNSUPPORTED: &str = "disk observation requires macOS";

    pub(in crate::test_ramdisk::ram) fn mounts() -> Result<Vec<Mount>, String> {
        Err(UNSUPPORTED.into())
    }

    pub(in crate::test_ramdisk::ram) fn mounted_at(_: &Path) -> Result<MountedVolume, String> {
        Err(UNSUPPORTED.into())
    }

    pub(in crate::test_ramdisk::ram) fn device_nodes() -> Result<Vec<String>, String> {
        Err(UNSUPPORTED.into())
    }

    pub(in crate::test_ramdisk::ram) fn sysctl_text(_: &str) -> Result<String, String> {
        Err(UNSUPPORTED.into())
    }

    pub(in crate::test_ramdisk::ram) fn sysctl_u64(_: &str) -> Result<u64, String> {
        Err(UNSUPPORTED.into())
    }

    pub(in crate::test_ramdisk::ram) fn sysctl_time(
        _: &str,
    ) -> Result<std::time::SystemTime, String> {
        Err(UNSUPPORTED.into())
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use super::{Mount, MountedVolume};
    use std::ffi::{CStr, CString};
    use std::io;
    use std::os::fd::{AsRawFd, OwnedFd};
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::OpenOptionsExt;
    use std::path::Path;

    fn text(bytes: &[libc::c_char]) -> Result<String, String> {
        let bytes: Vec<u8> = bytes.iter().map(|&byte| byte as u8).collect();
        CStr::from_bytes_until_nul(&bytes)
            .map_err(|_| "unterminated mount name".to_owned())?
            .to_str()
            .map(str::to_owned)
            .map_err(|_| "non-UTF-8 mount name".to_owned())
    }

    fn mount(entry: &libc::statfs) -> Result<Mount, String> {
        Ok(Mount {
            from: text(&entry.f_mntfromname)?,
            on: text(&entry.f_mntonname)?,
            fstype: text(&entry.f_fstypename)?,
        })
    }

    /// Every mounted filesystem, as `getfsstat(MNT_NOWAIT)` (what `mount`
    /// prints) lists it.
    pub(in crate::test_ramdisk::ram) fn mounts() -> Result<Vec<Mount>, String> {
        let error = |error: io::Error| format!("read the mount table: {error}");
        // A mount added between the count and the read is caught by asking
        // for one more entry than counted and retrying when it is filled.
        for _ in 0..8 {
            let count = unsafe { libc::getfsstat(std::ptr::null_mut(), 0, libc::MNT_NOWAIT) };
            let count = usize::try_from(count).map_err(|_| error(io::Error::last_os_error()))?;
            let mut entries: Vec<libc::statfs> = Vec::with_capacity(count + 1);
            let size = std::mem::size_of::<libc::statfs>() * (count + 1);
            let read = unsafe {
                libc::getfsstat(
                    entries.as_mut_ptr(),
                    libc::c_int::try_from(size).map_err(|_| "mount table too large")?,
                    libc::MNT_NOWAIT,
                )
            };
            let read = usize::try_from(read).map_err(|_| error(io::Error::last_os_error()))?;
            if read > count {
                continue;
            }
            unsafe { entries.set_len(read) };
            return entries.iter().map(mount).collect();
        }
        Err("the mount table kept changing while it was read".into())
    }

    /// The filesystem mounted at `path`, read through one descriptor so its
    /// device, mount point, type, UUID and name describe the same mount.
    pub(in crate::test_ramdisk::ram) fn mounted_at(path: &Path) -> Result<MountedVolume, String> {
        let error = |error: io::Error| format!("read the volume at {}: {error}", path.display());
        // The descriptor closes before this returns: an open file would make
        // the volume look in use to lsof and busy to detach.
        let root: OwnedFd = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(path)
            .map_err(error)?
            .into();
        let mut entry: libc::statfs = unsafe { std::mem::zeroed() };
        if unsafe { libc::fstatfs(root.as_raw_fd(), &mut entry) } != 0 {
            return Err(error(io::Error::last_os_error()));
        }
        let mount = mount(&entry)?;
        let (uuid, name) = volume_identity(&root).map_err(error)?;
        Ok(MountedVolume { mount, uuid, name })
    }

    /// The volume UUID and name of the filesystem whose root `root` is.
    fn volume_identity(root: &OwnedFd) -> io::Result<(String, String)> {
        // getattrlist(2) packs the requested attributes in bit order after
        // the total length: the name's reference, then the 16-byte UUID.
        let mut request = libc::attrlist {
            bitmapcount: libc::ATTR_BIT_MAP_COUNT,
            reserved: 0,
            commonattr: 0,
            volattr: libc::ATTR_VOL_INFO | libc::ATTR_VOL_NAME | libc::ATTR_VOL_UUID,
            dirattr: 0,
            fileattr: 0,
            forkattr: 0,
        };
        let mut buffer = [0u8; 2048];
        if unsafe {
            libc::fgetattrlist(
                root.as_raw_fd(),
                (&raw mut request).cast(),
                buffer.as_mut_ptr().cast(),
                buffer.len(),
                0,
            )
        } != 0
        {
            return Err(io::Error::last_os_error());
        }
        let invalid = || io::Error::other("invalid volume attributes");
        let word = |at: usize| -> io::Result<[u8; 4]> {
            buffer
                .get(at..at + 4)
                .and_then(|bytes| bytes.try_into().ok())
                .ok_or_else(invalid)
        };
        let length = u32::from_ne_bytes(word(0)?) as usize;
        let reference = 4;
        let offset = i32::from_ne_bytes(word(reference)?);
        let name_length = u32::from_ne_bytes(word(reference + 4)?) as usize;
        let uuid = buffer.get(12..28).ok_or_else(invalid)?;
        let start = usize::try_from(offset)
            .ok()
            .and_then(|offset| offset.checked_add(reference))
            .ok_or_else(invalid)?;
        let end = start.checked_add(name_length).ok_or_else(invalid)?;
        if length > buffer.len() || end > length || name_length == 0 {
            return Err(invalid());
        }
        let name = CStr::from_bytes_until_nul(&buffer[start..end])
            .map_err(|_| invalid())?
            .to_str()
            .map_err(|_| invalid())?
            .to_owned();
        let uuid = format!(
            "{}-{}-{}-{}-{}",
            hex(&uuid[0..4]),
            hex(&uuid[4..6]),
            hex(&uuid[6..8]),
            hex(&uuid[8..10]),
            hex(&uuid[10..16])
        );
        Ok((uuid, name))
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|byte| format!("{byte:02X}")).collect()
    }

    /// The names of the device nodes in /dev, the set `diskutil list` shows.
    pub(in crate::test_ramdisk::ram) fn device_nodes() -> Result<Vec<String>, String> {
        let error = |error: io::Error| format!("read /dev: {error}");
        std::fs::read_dir("/dev")
            .map_err(error)?
            .map(|entry| {
                let entry = entry.map_err(error)?;
                Ok(String::from_utf8_lossy(entry.file_name().as_bytes()).into_owned())
            })
            .collect()
    }

    fn sysctl(name: &str, value: *mut libc::c_void, size: &mut usize) -> Result<(), String> {
        let key = CString::new(name).map_err(|_| "invalid sysctl name")?;
        if unsafe { libc::sysctlbyname(key.as_ptr(), value, size, std::ptr::null_mut(), 0) } != 0 {
            return Err(format!("sysctl {name}: {}", io::Error::last_os_error()));
        }
        Ok(())
    }

    pub(in crate::test_ramdisk::ram) fn sysctl_text(name: &str) -> Result<String, String> {
        let mut buffer = [0u8; 256];
        let mut size = buffer.len();
        sysctl(name, buffer.as_mut_ptr().cast(), &mut size)?;
        CStr::from_bytes_until_nul(&buffer[..size.min(buffer.len())])
            .ok()
            .and_then(|text| text.to_str().ok())
            .map(str::to_owned)
            .ok_or_else(|| format!("sysctl {name}: invalid text"))
    }

    pub(in crate::test_ramdisk::ram) fn sysctl_u64(name: &str) -> Result<u64, String> {
        let mut value = 0u64;
        let mut size = std::mem::size_of::<u64>();
        sysctl(name, (&raw mut value).cast(), &mut size)?;
        if size != std::mem::size_of::<u64>() {
            return Err(format!("sysctl {name}: unexpected size {size}"));
        }
        Ok(value)
    }

    /// A `struct timeval` sysctl value, such as `kern.boottime`.
    pub(in crate::test_ramdisk::ram) fn sysctl_time(
        name: &str,
    ) -> Result<std::time::SystemTime, String> {
        let mut value: libc::timeval = unsafe { std::mem::zeroed() };
        let mut size = std::mem::size_of::<libc::timeval>();
        sysctl(name, (&raw mut value).cast(), &mut size)?;
        let (Ok(seconds), Ok(micros)) = (u64::try_from(value.tv_sec), u32::try_from(value.tv_usec))
        else {
            return Err(format!("sysctl {name}: invalid time"));
        };
        if size != std::mem::size_of::<libc::timeval>() || seconds == 0 || micros >= 1_000_000 {
            return Err(format!("sysctl {name}: invalid time"));
        }
        Ok(std::time::UNIX_EPOCH + std::time::Duration::new(seconds, micros * 1_000))
    }
}
