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
        let Some(object) = read_config(path, waiting)? else {
            return Ok(Self::default());
        };
        let contextual_error =
            |error: io::Error| io::Error::other(format!("{}: {error}", path.display()));
        let slots = object
            .get("slots")
            .and_then(positive_integer)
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
        Ok(Self {
            slots,
            cargo_build_jobs: optional_number("cargoBuildJobs")?,
            nextest_test_threads: optional_number("nextestTestThreads")?,
        })
    }
}

fn read_config(path: &Path, waiting: bool) -> io::Result<Option<serde_json::Map<String, Value>>> {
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
        Err(_) => return Ok(None),
    };
    let metadata = match file.metadata() {
        Ok(metadata) => metadata,
        Err(error) if waiting => return Err(contextual_error(error)),
        Err(_) => return Ok(None),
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
            Ok(None)
        };
    }
    let config: Value = serde_json::from_slice(&bytes)
        .map_err(|error| io::Error::other(format!("{}: {error}", path.display())))?;
    let Value::Object(object) = config else {
        return Err(contextual_error(io::Error::other(
            "expected a configuration object",
        )));
    };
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
    Ok(Some(object))
}

#[cfg(any(target_os = "macos", test))]
pub(super) fn ramdisk_overrides(path: &Path) -> io::Result<(Option<u64>, Option<u64>)> {
    let Some(object) = read_config(path, false)? else {
        return Ok((None, None));
    };
    let number = |key: &str| {
        object
            .get(key)
            .map(|value| {
                positive_integer(value).ok_or_else(|| {
                    io::Error::other(format!(
                        "{}: expected {key} as a positive integer",
                        path.display()
                    ))
                })
            })
            .transpose()
    };
    Ok((number("testRamdiskMib")?, number("testRamdiskVolumes")?))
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
    fn admission_ignores_invalid_ramdisk_fields() {
        let admission = load(
            r#"{"slots":2,"cargoBuildJobs":4,"testRamdiskVolumes":0,"testRamdiskMib":"invalid"}"#,
        )
        .unwrap();
        assert_eq!(admission.slots, 2);
        assert_eq!(admission.cargo_build_jobs, 4);
    }

    #[test]
    fn test_ramdisk_overrides_are_optional_positive_integers() {
        let load = |text: &str| {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("heavy-check-slot.json");
            std::fs::write(&path, text).unwrap();
            super::ramdisk_overrides(&path)
        };
        let plain = load(r#"{"slots":1}"#).unwrap();
        assert_eq!(plain, (None, None));
        let tuned = load(r#"{"slots":1,"testRamdiskMib":8192,"testRamdiskVolumes":2}"#).unwrap();
        assert_eq!(tuned, (Some(8192), Some(2)));
        let independent = load(r#"{"slots":0,"cargoBuildJobs":"invalid","nextestTestThreads":null,"testRamdiskMib":8192,"testRamdiskVolumes":2}"#).unwrap();
        assert_eq!(independent, (Some(8192), Some(2)));
        let error = load(r#"{"slots":1,"testRamdiskVolumes":0}"#).err().unwrap();
        assert!(error.to_string().contains("testRamdiskVolumes"), "{error}");
    }

    #[test]
    fn both_consumers_reject_invalid_shared_configuration() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("heavy-check-slot.json");
        for text in ["{", "[]", r#"{"slots":1,"unknown":1}"#] {
            std::fs::write(&path, text).unwrap();
            assert!(Admission::load(&path, false).is_err(), "{text}");
            assert!(super::ramdisk_overrides(&path).is_err(), "{text}");
        }
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert!(Admission::load(&link, false).is_err());
        assert!(super::ramdisk_overrides(&link).is_err());
    }
}
