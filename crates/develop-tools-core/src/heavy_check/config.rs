//! Account-wide admission policy. The account home is resolved independently of HOME.
use super::state::AccountSource;
use serde_json::Value;
use std::fs::OpenOptions;
use std::io::{self, Read};
use std::os::unix::fs::OpenOptionsExt;

const CONFIG: &str = ".config/develop-tools/heavy-check-slot.json";

pub(super) struct Admission {
    pub slots: u8,
}

impl Default for Admission {
    fn default() -> Self {
        Self { slots: 1 }
    }
}

impl Admission {
    pub fn load(source: &impl AccountSource) -> io::Result<Self> {
        let path = source
            .account()
            .map_err(io::Error::other)?
            .home
            .join(CONFIG);
        let contextual_error =
            |error: io::Error| io::Error::other(format!("{}: {error}", path.display()));
        let mut file = match OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&path)
        {
            Ok(file) => file,
            // A rejected symlink is an invalid config entry, just like a non-regular file.
            Err(error) if error.raw_os_error() == Some(libc::ELOOP) => {
                return Err(contextual_error(error));
            }
            Err(_) => return Ok(Self::default()),
        };
        let Ok(metadata) = file.metadata() else {
            return Ok(Self::default());
        };
        if !metadata.is_file() {
            return Err(contextual_error(io::Error::other(
                "config is not a regular file",
            )));
        }
        let mut bytes = Vec::new();
        if file.read_to_end(&mut bytes).is_err() {
            return Ok(Self::default());
        }
        let config: Value = serde_json::from_slice(&bytes)
            .map_err(|error| io::Error::other(format!("{}: {error}", path.display())))?;
        let slots = config["slots"]
            .as_u64()
            .and_then(|value| u8::try_from(value).ok())
            .filter(|value| *value > 0);
        match (slots, config.as_object().map(|object| object.len())) {
            (Some(slots), Some(1)) => Ok(Self { slots }),
            _ => Err(io::Error::other(format!(
                "{}: expected slots (1–255)",
                path.display()
            ))),
        }
    }
}
