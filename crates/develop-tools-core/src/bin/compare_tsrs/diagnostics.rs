use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};

use serde_json::{Value, json};

#[derive(Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Diagnostic {
    File { code: u32, file: PathBuf, line: u32 },
    Global { code: u32 },
}

impl Diagnostic {
    pub fn is_setup_failure(&self) -> bool {
        let (Self::File { code, .. } | Self::Global { code }) = self;
        // Setup failures must not satisfy a negative fixture even if both
        // compilers agree. Missing modules and their type declarations also
        // require human inspection before they can count as parity.
        matches!(
            code,
            2307 | 2318
                | 2688
                | 2792
                | 5009
                | 5012
                | 5023
                | 5042
                | 5058
                | 5083
                | 5112
                | 6053
                | 7016
                | 18002
                | 18003
        )
    }

    pub fn json(&self) -> Value {
        match self {
            Self::File { code, file, line } => {
                json!({"kind":"file", "code":code, "file":file, "line":line})
            }
            Self::Global { code } => json!({"kind":"global", "code":code}),
        }
    }
}

fn positive_integer(text: &str) -> Option<u32> {
    text.bytes()
        .all(|byte| byte.is_ascii_digit())
        .then(|| text.parse::<u32>().ok())
        .flatten()
        .filter(|number| *number > 0)
}

fn repo_file(root: &Path, cwd: &Path, file: &str) -> Option<PathBuf> {
    if file.is_empty() || file.ends_with('/') {
        return None;
    }
    let path = cwd.join(file);
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !normalized.pop() {
                    return None;
                }
            }
            other => normalized.push(other),
        }
    }
    let path = normalized.strip_prefix(root).ok()?;
    (!path.as_os_str().is_empty()).then(|| path.to_owned())
}

fn header(root: &Path, cwd: &Path, line: &str) -> Option<Diagnostic> {
    let (location, body) = if let Some(body) = line.strip_prefix("error TS") {
        (None, body)
    } else {
        let (location, body) = line.split_once("): error TS")?;
        (Some(location), body)
    };
    let (code, message) = body.split_once(": ")?;
    let code = positive_integer(code)?;
    if message.trim().is_empty() {
        return None;
    }
    match location {
        None => Some(Diagnostic::Global { code }),
        Some(location) => {
            let (file, coordinates) = location.rsplit_once('(')?;
            let (line, column) = coordinates.split_once(',')?;
            positive_integer(column)?;
            Some(Diagnostic::File {
                code,
                file: repo_file(root, cwd, file)?,
                line: positive_integer(line)?,
            })
        }
    }
}

pub fn parse(
    root: &Path,
    cwd: &Path,
    stdout: &[u8],
    stderr: &[u8],
) -> Result<BTreeSet<Diagnostic>, &'static str> {
    let mut diagnostics = BTreeSet::new();
    for output in [stdout, stderr] {
        let output = std::str::from_utf8(output).map_err(|_| "invalid_diagnostic_output")?;
        let mut continuation = false;
        for line in output.lines() {
            if line.trim().is_empty() {
                continue;
            }
            if line
                .chars()
                .any(|character| character.is_control() && character != '\t')
            {
                return Err("invalid_diagnostic_output");
            }
            if line.starts_with([' ', '\t']) {
                let text = line.trim_start();
                if !continuation || text.starts_with("error TS") || text.contains("): error TS") {
                    return Err("invalid_diagnostic_output");
                }
                continue;
            }
            let diagnostic = header(root, cwd, line).ok_or("invalid_diagnostic_output")?;
            diagnostics.insert(diagnostic);
            continuation = true;
        }
    }
    Ok(diagnostics)
}
