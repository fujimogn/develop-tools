//! Account-wide admission policy. The account home is resolved independently of HOME.
use super::state::AccountSource;
use serde_json::Value;
use std::fs::OpenOptions;
use std::io::{self, Read};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

const CONFIG: &str = ".config/develop-tools/heavy-check-slot.json";

const DEFAULT_PARALLELISM: u64 = 8;

pub(super) struct Admission {
    pub slots: u8,
    pub cargo_build_jobs: u64,
    pub nextest_test_threads: u64,
    /// `run-test-ramdisk`'s budget overrides. heavy-check itself ignores them.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub test_ramdisk_mib: Option<u64>,
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub test_ramdisk_volumes: Option<u64>,
}

fn positive_integer(value: &Value) -> Option<u64> {
    value.as_u64().filter(|value| *value > 0)
}

impl Default for Admission {
    fn default() -> Self {
        Self {
            slots: 1,
            cargo_build_jobs: DEFAULT_PARALLELISM,
            nextest_test_threads: DEFAULT_PARALLELISM,
            test_ramdisk_mib: None,
            test_ramdisk_volumes: None,
        }
    }
}

impl Admission {
    pub fn path(source: &impl AccountSource) -> io::Result<PathBuf> {
        Ok(source
            .account()
            .map_err(io::Error::other)?
            .home
            .join(CONFIG))
    }

    pub fn load(path: &Path, waiting: bool) -> io::Result<Self> {
        let contextual_error =
            |error: io::Error| io::Error::other(format!("{}: {error}", path.display()));
        let mut file = match OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)
        {
            Ok(file) => file,
            // A rejected symlink is an invalid config entry, just like a non-regular file.
            Err(error) if error.raw_os_error() == Some(libc::ELOOP) => {
                return Err(contextual_error(error));
            }
            Err(error) if waiting && error.kind() != io::ErrorKind::NotFound => {
                return Err(contextual_error(error));
            }
            Err(_) => return Ok(Self::default()),
        };
        let metadata = match file.metadata() {
            Ok(metadata) => metadata,
            Err(error) if waiting => return Err(contextual_error(error)),
            Err(_) => return Ok(Self::default()),
        };
        if !metadata.is_file() {
            return Err(contextual_error(io::Error::other(
                "config is not a regular file",
            )));
        }
        let mut bytes = Vec::new();
        if let Err(error) = file.read_to_end(&mut bytes) {
            return if waiting {
                Err(contextual_error(error))
            } else {
                Ok(Self::default())
            };
        }
        let config: Value = serde_json::from_slice(&bytes)
            .map_err(|error| io::Error::other(format!("{}: {error}", path.display())))?;
        let object = config.as_object().ok_or_else(|| {
            contextual_error(io::Error::other("expected an object with slots (1–255)"))
        })?;
        if object.keys().any(|key| {
            !matches!(
                key.as_str(),
                "slots"
                    | "cargoBuildJobs"
                    | "nextestTestThreads"
                    | "testRamdiskMib"
                    | "testRamdiskVolumes"
            )
        }) {
            return Err(contextual_error(io::Error::other(
                "unknown heavy-check option",
            )));
        }
        let slots = positive_integer(&config["slots"])
            .and_then(|value| u8::try_from(value).ok())
            .ok_or_else(|| contextual_error(io::Error::other("expected slots (1–255)")))?;
        let optional_number = |key: &str| {
            object.get(key).map_or(Ok(DEFAULT_PARALLELISM), |value| {
                positive_integer(value).ok_or_else(|| {
                    contextual_error(io::Error::other(format!(
                        "expected {key} as a positive integer"
                    )))
                })
            })
        };
        let override_number = |key: &str| {
            object
                .get(key)
                .map(|value| {
                    positive_integer(value).ok_or_else(|| {
                        contextual_error(io::Error::other(format!(
                            "expected {key} as a positive integer"
                        )))
                    })
                })
                .transpose()
        };
        Ok(Self {
            slots,
            cargo_build_jobs: optional_number("cargoBuildJobs")?,
            nextest_test_threads: optional_number("nextestTestThreads")?,
            test_ramdisk_mib: override_number("testRamdiskMib")?,
            test_ramdisk_volumes: override_number("testRamdiskVolumes")?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::Admission;

    fn load(text: &str) -> std::io::Result<Admission> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("heavy-check-slot.json");
        std::fs::write(&path, text).unwrap();
        Admission::load(&path, false)
    }

    #[test]
    fn test_ramdisk_overrides_are_optional_positive_integers() {
        let plain = load(r#"{"slots":1}"#).unwrap();
        assert_eq!(
            (plain.test_ramdisk_mib, plain.test_ramdisk_volumes),
            (None, None)
        );
        let tuned = load(r#"{"slots":1,"testRamdiskMib":8192,"testRamdiskVolumes":2}"#).unwrap();
        assert_eq!(
            (tuned.test_ramdisk_mib, tuned.test_ramdisk_volumes),
            (Some(8192), Some(2))
        );
        let error = load(r#"{"slots":1,"testRamdiskVolumes":0}"#).err().unwrap();
        assert!(error.to_string().contains("testRamdiskVolumes"), "{error}");
    }
}
