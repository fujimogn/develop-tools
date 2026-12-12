//! Transfer only objects missing from a checked origin history, without publishing a ref.
use super::{CheckError, git_stdout, valid_sha};
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

pub(super) const MAX_BYTES: u64 = 64 * 1024 * 1024;
const CREATE_TIMEOUT: Duration = Duration::from_secs(60);
const BUNDLE_REF: &str = "refs/heads/platform-check";

pub(in crate::preflight) struct Bundle {
    _temp: tempfile::TempDir,
    pub(super) path: PathBuf,
    pub(super) base: String,
    pub(super) reference: String,
}

impl Bundle {
    pub(in crate::preflight) fn prepare(
        root: &Path,
        integration: &str,
        sha: &str,
    ) -> Result<Option<Self>, CheckError> {
        let reference = format!("refs/heads/{integration}");
        git_stdout(root, &["check-ref-format", &reference]).map_err(CheckError::invalid)?;
        let advertised = git_stdout(root, &["ls-remote", "--refs", "origin", &reference])
            .map_err(|_| CheckError::unavailable("origin の統合先を照会できません"))?;
        let Some((origin, matched_ref)) = advertised.split_once('\t') else {
            return Err(CheckError::invalid("origin の統合先が確定できません"));
        };
        if matched_ref != reference || !valid_sha(origin) {
            return Err(CheckError::invalid(
                "origin の統合先が一意の完全 SHA を返しません",
            ));
        }
        if origin == sha {
            return Ok(None);
        }
        let base = git_stdout(root, &["merge-base", origin, sha]).map_err(|_| {
            CheckError::invalid(
                "origin と候補の共通祖先を照合できません。統合先を fetch して再試行してください",
            )
        })?;
        if !valid_sha(&base) {
            return Err(CheckError::invalid("共通祖先が完全 SHA ではありません"));
        }
        if base == sha {
            return Ok(None);
        }

        let invalid =
            |error: std::io::Error| CheckError::invalid(format!("bundle を作れません: {error}"));
        let temp = tempfile::Builder::new()
            .prefix("develop-meta-platform-check-")
            .tempdir()
            .map_err(invalid)?;
        let staging = temp.path().join("repo");
        fs::create_dir(&staging).map_err(invalid)?;
        git_stdout(&staging, &["init", "--bare", "--object-format=sha1"])
            .map_err(CheckError::invalid)?;
        let objects = git_stdout(
            root,
            &[
                "rev-parse",
                "--path-format=absolute",
                "--git-path",
                "objects",
            ],
        )
        .map_err(CheckError::invalid)?;
        if objects.contains(['\r', '\n']) || !Path::new(&objects).is_absolute() {
            return Err(CheckError::invalid("Git object directory が不正です"));
        }
        fs::write(
            staging.join("objects/info/alternates"),
            format!("{objects}\n"),
        )
        .map_err(invalid)?;
        git_stdout(&staging, &["update-ref", BUNDLE_REF, sha]).map_err(CheckError::invalid)?;

        let path = temp.path().join("candidate.bundle");
        let file = File::create(&path).map_err(invalid)?;
        let mut child = develop_tools_core::git(&staging)
            .env("GIT_NO_REPLACE_OBJECTS", "1")
            .args([
                "bundle",
                "create",
                "--version=2",
                "-",
                BUNDLE_REF,
                &format!("^{base}"),
            ])
            .stdout(Stdio::from(file.try_clone().map_err(invalid)?))
            .spawn()
            .map_err(invalid)?;
        let deadline = Instant::now() + CREATE_TIMEOUT;
        loop {
            let check = (|| {
                if file.metadata()?.len() > MAX_BYTES || Instant::now() >= deadline {
                    return Err(std::io::Error::other(
                        "bundle が転送サイズまたは作成時間の上限を超えました",
                    ));
                }
                child.try_wait()
            })();
            match check {
                Ok(Some(status)) if status.success() => break,
                Ok(Some(status)) => {
                    return Err(CheckError::invalid(format!("git bundle create: {status}")));
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(25)),
                Err(error) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(invalid(error));
                }
            }
        }
        if file.metadata().map_err(invalid)?.len() > MAX_BYTES {
            return Err(CheckError::invalid("bundle が転送サイズの上限を超えました"));
        }
        Ok(Some(Self {
            _temp: temp,
            path,
            base,
            reference,
        }))
    }
}
