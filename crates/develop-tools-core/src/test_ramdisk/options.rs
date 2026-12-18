//! The calling contract, checked once at the entry.

use std::collections::HashSet;
use std::ffi::OsString;

/// The calling contract versions this build accepts, oldest first.
pub const SUPPORTED_PROTOCOLS: &[u32] = &[1];
/// The largest RAM volume one run may request.
pub const MAX_SIZE_MIB: u64 = 6144;
const MAX_LABEL_BYTES: usize = 32;

/// A validated request. Only [`Options::parse`] builds one.
#[derive(Debug, Clone)]
pub struct Options {
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub(super) size_mib: u64,
    pub(super) repository: String,
    pub(super) check: String,
    pub(super) fixtures: Vec<String>,
    pub(super) command: Vec<OsString>,
}

impl Options {
    /// Parse `--protocol 1 --size-mib N --repo NAME --check NAME
    /// [--fixture NAME]... -- COMMAND [ARG...]`. The error names the bad value.
    pub fn parse(mut arguments: Vec<OsString>) -> Result<Self, String> {
        let separator = arguments
            .iter()
            .position(|argument| argument == "--")
            .ok_or("expected -- before the callback")?;
        let command = arguments.split_off(separator + 1);
        arguments.pop();
        let mut protocol = None;
        let mut size_mib = None;
        let mut repository = None;
        let mut check = None;
        let mut fixtures = Vec::new();
        let mut arguments = arguments.iter();
        while let Some(flag) = arguments.next() {
            let flag = flag.to_str().ok_or("option names must be ASCII")?;
            let value = arguments
                .next()
                .and_then(|argument| argument.to_str())
                .ok_or_else(|| format!("expected a value for {flag}"))?;
            let destination = match flag {
                "--protocol" => &mut protocol,
                "--size-mib" => &mut size_mib,
                "--repo" => &mut repository,
                "--check" => &mut check,
                "--fixture" => {
                    fixtures.push(value.to_owned());
                    continue;
                }
                _ => return Err(format!("unknown option {flag}")),
            };
            if destination.replace(value).is_some() {
                return Err(format!("duplicate option {flag}"));
            }
        }

        let protocol = protocol.ok_or("missing --protocol")?;
        if !protocol.parse().is_ok_and(supports_protocol) {
            return Err(format!(
                "--protocol {protocol}: this build supports {}",
                SUPPORTED_PROTOCOLS
                    .iter()
                    .map(u32::to_string)
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        let size = size_mib.ok_or("missing --size-mib")?;
        let size_mib = size
            .parse::<u64>()
            .ok()
            .filter(|size| (1..=MAX_SIZE_MIB).contains(size))
            .ok_or_else(|| {
                format!("--size-mib {size}: expected an integer from 1 to {MAX_SIZE_MIB}")
            })?;
        let repository = label("--repo", repository.ok_or("missing --repo")?)?;
        let check = label("--check", check.ok_or("missing --check")?)?;
        let mut seen = HashSet::new();
        let fixtures = fixtures
            .into_iter()
            .map(|name| {
                let name = label("--fixture", &name)?;
                if !seen.insert(name.clone()) {
                    return Err(format!("--fixture {name}: listed more than once"));
                }
                Ok(name)
            })
            .collect::<Result<Vec<_>, String>>()?;
        if command.first().is_none_or(|program| program.is_empty()) {
            return Err("expected a callback command after --".into());
        }
        Ok(Self {
            size_mib,
            repository,
            check,
            fixtures,
            command,
        })
    }
}

/// Whether this build accepts `--protocol version`.
pub fn supports_protocol(version: u32) -> bool {
    SUPPORTED_PROTOCOLS.contains(&version)
}

fn label(flag: &str, value: &str) -> Result<String, String> {
    let valid = value.len() <= MAX_LABEL_BYTES
        && value.split('-').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        });
    if valid {
        Ok(value.to_owned())
    } else {
        Err(format!(
            "{flag} {value:?}: expected 1-{MAX_LABEL_BYTES} bytes of lowercase ASCII letters or digits separated by single hyphens"
        ))
    }
}

#[cfg(test)]
impl Options {
    /// A request built directly, for tests that bypass the CLI.
    pub(super) fn for_test(repository: &str, check: &str, size_mib: u64, command: &[&str]) -> Self {
        Self {
            size_mib,
            repository: repository.into(),
            check: check.into(),
            fixtures: Vec::new(),
            command: command.iter().map(OsString::from).collect(),
        }
    }
}
