use std::path::Path;

use develop_tools_core::{RELEASE_BRANCH, develop_tools_manifest};

mod process {
    use std::{
        io,
        process::{Command, Output},
        time::Duration,
    };

    const MAX_SPAWN_ATTEMPTS: usize = 20;
    const SPAWN_RETRY_DELAY: Duration = Duration::from_millis(10);

    pub(crate) fn output_retrying_text_file_busy(command: &mut Command) -> io::Result<Output> {
        for attempt in 0..MAX_SPAWN_ATTEMPTS {
            match command.output() {
                Err(error)
                    if error.raw_os_error() == Some(libc::ETXTBSY)
                        && attempt + 1 < MAX_SPAWN_ATTEMPTS =>
                {
                    std::thread::sleep(SPAWN_RETRY_DELAY);
                }
                other => return other,
            }
        }
        unreachable!("final attempt always returns")
    }
}

pub mod dependency;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Light,
    Heavy,
}

// CI と Shipper の軽量判定には、従来の記録パスを使う。
fn is_ci_light_path(path: &str) -> bool {
    path == "TODO.md"
        || path == "CHANGELOG.md"
        || (path.starts_with("docs/reviews/")
            && path.ends_with(".md")
            && path.len() > "docs/reviews/.md".len())
}

pub fn classify_paths(paths: Option<&[String]>) -> Scope {
    classify_paths_with(paths, is_ci_light_path)
}

fn classify_paths_with(paths: Option<&[String]>, allowed: impl Fn(&str) -> bool) -> Scope {
    match paths {
        Some(paths) if !paths.is_empty() && paths.iter().all(|path| allowed(path)) => Scope::Light,
        _ => Scope::Heavy,
    }
}

fn valid_sha(value: &str) -> bool {
    value.len() == 40 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub fn decide_push_scope(
    event: &str,
    forced: Option<bool>,
    before: &str,
    head: &str,
    paths: Option<&[String]>,
) -> Scope {
    if !matches!(event, "push" | "schedule" | "workflow_dispatch")
        || forced != Some(false)
        || !valid_range(before, head)
    {
        return Scope::Heavy;
    }
    classify_paths(paths)
}

fn valid_range(before: &str, head: &str) -> bool {
    valid_sha(before) && valid_sha(head) && before.bytes().any(|byte| byte != b'0')
}

pub fn decide_shipper_scope(
    root: &Path,
    before: &str,
    head: &str,
    paths: Option<&[String]>,
) -> Scope {
    const DOCS_STANDARD: &str = "docs/develop-docs.md";

    if !valid_range(before, head) {
        return Scope::Heavy;
    }
    let docs_standard_is_tracked = std::cell::OnceCell::new();
    classify_paths_with(paths, |path| {
        is_ci_light_path(path)
            || (path == DOCS_STANDARD
                && *docs_standard_is_tracked.get_or_init(|| {
                    git(root, &["ls-tree", head, "--", DOCS_STANDARD]).is_some_and(|entry| {
                        entry.starts_with(b"100644 blob ") || entry.starts_with(b"100755 blob ")
                    })
                }))
    })
}

fn git(root: &Path, args: &[&str]) -> Option<Vec<u8>> {
    let mut command = develop_tools_core::git(root);
    command.arg("--no-replace-objects").args(args);
    let output = process::output_retrying_text_file_busy(&mut command).ok()?;
    output.status.success().then_some(output.stdout)
}

fn is_pre_push_light_path(path: &str) -> bool {
    path.ends_with(".md")
        && !path
            .split('/')
            .any(|component| matches!(component, "tests" | "fixtures"))
}

/// Skip only a single complete update of the configured integration ref.
pub fn decide_pre_push_scope(root: &Path, input: &str) -> Scope {
    let mut lines = input.lines();
    let Some(line) = lines.next() else {
        return Scope::Heavy;
    };
    let mut fields = line.split_ascii_whitespace();
    let (Some(local_ref), Some(head), Some(remote_ref), Some(before), None) = (
        fields.next(),
        fields.next(),
        fields.next(),
        fields.next(),
        fields.next(),
    ) else {
        return Scope::Heavy;
    };
    if lines.next().is_some()
        || !local_ref.starts_with("refs/heads/")
        || !remote_ref.starts_with("refs/heads/")
        || !valid_range(before, head)
        || git(root, &["rev-parse", "--is-shallow-repository"]).as_deref() != Some(b"false\n")
        || integration_ref(root, head).as_deref() != Some(remote_ref)
    {
        return Scope::Heavy;
    }

    // Raw records also expose changes of mode, including symlinks and gitlinks.
    let Some(output) = change_log(root, before, head, "--raw") else {
        return Scope::Heavy;
    };
    let Some(records) = output.strip_suffix(b"\0") else {
        return Scope::Heavy;
    };
    let mut fields = records.split(|byte| *byte == 0);
    while let Some(header) = fields.next() {
        let Some(path) = fields
            .next()
            .and_then(|bytes| std::str::from_utf8(bytes).ok())
        else {
            return Scope::Heavy;
        };
        let mut modes = header.split(|byte| *byte == b' ');
        if !is_pre_push_light_path(path)
            || !matches!(modes.next(), Some(b":100644" | b":000000"))
            || !matches!(modes.next(), Some(b"100644" | b"000000"))
        {
            return Scope::Heavy;
        }
    }
    Scope::Light
}

fn integration_ref(root: &Path, head: &str) -> Option<String> {
    let entries = git(
        root,
        &[
            "ls-tree",
            "-z",
            "--full-tree",
            head,
            "--",
            develop_tools_manifest::PATH,
            develop_tools_manifest::LEGACY_PATH,
        ],
    )?;
    let [entry, empty] = entries.split(|byte| *byte == 0).collect::<Vec<_>>()[..] else {
        return None;
    };
    let pin = develop_tools_manifest::PATH;
    if !empty.is_empty()
        || !entry.starts_with(b"100644 blob ")
        || entry.split(|byte| *byte == b'\t').nth(1) != Some(pin.as_bytes())
    {
        return None;
    }
    let bytes = git(root, &["cat-file", "blob", &format!("{head}:{pin}")])?;
    let value = serde_json::from_slice(&bytes).ok()?;
    let declaration = develop_tools_manifest::declaration(&value).ok()?;
    let branch = declaration
        .integration_branch
        .as_deref()
        .unwrap_or(RELEASE_BRANCH);
    Some(format!("refs/heads/{branch}"))
}

fn change_log(root: &Path, before: &str, head: &str, format: &str) -> Option<Vec<u8>> {
    if !valid_sha(before) || !valid_sha(head) {
        return None;
    }
    git(root, &["merge-base", "--is-ancestor", before, head])?;
    let range = format!("{before}..{head}");
    // 各 merge 親との差分を含め、rename は旧・新 path を両方数える。
    git(
        root,
        &[
            "log",
            "--diff-merges=separate",
            "--format=",
            format,
            "-z",
            "--no-renames",
            "--ignore-submodules=none",
            &range,
            "--",
        ],
    )
}

pub fn changed_paths(root: &Path, before: &str, head: &str) -> Option<Vec<String>> {
    let output = change_log(root, before, head, "--name-only")?;
    output
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty())
        .map(|path| String::from_utf8(path.to_vec()).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{Scope, classify_paths, decide_push_scope};

    fn paths(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_owned()).collect()
    }

    #[test]
    fn ci_keeps_the_narrow_document_set_light() {
        assert_eq!(
            classify_paths(Some(&paths(&[
                "docs/reviews/a.md",
                "TODO.md",
                "CHANGELOG.md",
            ]))),
            Scope::Light
        );
        for outside in [
            "README.md",
            "docs/reviews/a.txt",
            "docs/reference/a.md",
            "openspec/x.md",
            ".github/workflows/ci.yml",
            "config/x.json",
        ] {
            assert_eq!(
                classify_paths(Some(&paths(&["docs/reviews/a.md", outside]))),
                Scope::Heavy
            );
        }
        assert_eq!(classify_paths(Some(&[])), Scope::Heavy);
        assert_eq!(classify_paths(None), Scope::Heavy);
    }

    #[test]
    fn unknown_or_non_push_input_is_heavy() {
        let sha = "a".repeat(40);
        let allowed = paths(&["TODO.md"]);
        assert_eq!(
            decide_push_scope("push", Some(false), &sha, &sha, Some(&allowed)),
            Scope::Light
        );
        for event in ["pull_request", "unknown"] {
            assert_eq!(
                decide_push_scope(event, Some(false), &sha, &sha, Some(&allowed)),
                Scope::Heavy
            );
        }
        for event in ["schedule", "workflow_dispatch"] {
            assert_eq!(
                decide_push_scope(event, Some(false), &sha, &sha, Some(&allowed)),
                Scope::Light
            );
        }
        assert_eq!(
            decide_push_scope("push", Some(true), &sha, &sha, Some(&allowed)),
            Scope::Heavy
        );
        assert_eq!(
            decide_push_scope("push", None, &sha, &sha, Some(&allowed)),
            Scope::Heavy
        );
        assert_eq!(
            decide_push_scope("push", Some(false), &"0".repeat(40), &sha, Some(&allowed)),
            Scope::Heavy
        );
        assert_eq!(
            decide_push_scope("push", Some(false), &sha, &sha, None),
            Scope::Heavy
        );
    }
}
