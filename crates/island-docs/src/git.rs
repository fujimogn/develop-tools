//! git の index から tracked の path と本文を読む（design §5.1 の tracked 基準）。
//!
//! git の起動は [`develop_core::git`] を通し、継いだ `GIT_*` を落とす。
//! pre-commit が使う一時 index は `--index-file` で明示されたときだけ `GIT_INDEX_FILE` に入れる
//! （`check-staged-docs` と同じ扱い）。

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const COMMIT_LINK_UNKNOWN: &str =
    "commit link の object を一意に解決できません（未取得または不明）";
const COMMIT_LINK_AMBIGUOUS: &str = "commit link の object を一意に解決できません（曖昧なprefix）";
const COMMIT_LINK_NOT_COMMIT: &str = "commit link は commit 型の object を指してください";
const COMMIT_LINK_NOT_ANCESTOR: &str = "commit link が検査対象 commit の祖先ではありません";

/// 検査する repo（git の toplevel）。
#[derive(Debug)]
pub struct Repo {
    root: PathBuf,
    index_file: Option<PathBuf>,
}

/// index の 1 entry。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub mode: String,
    pub oid: String,
    pub path: String,
}

impl Entry {
    /// 本文を読める通常 file か（symlink と submodule は本文を読まない）。
    pub fn is_regular_file(&self) -> bool {
        self.mode == "100644" || self.mode == "100755"
    }
}

impl Repo {
    /// `cwd` を含む repo を開く。`index_file` は現在 worktree の git dir の下の通常 file に限る。
    pub fn discover(cwd: &Path, index_file: Option<&Path>) -> Result<Self, String> {
        let root = PathBuf::from(output_text(
            develop_core::git(cwd).args(["rev-parse", "--show-toplevel"]),
        )?);
        let index_file = match index_file {
            None => None,
            Some(path) => Some(validate_index_file(&root, path)?),
        };
        Ok(Self { root, index_file })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn git(&self) -> Command {
        let mut command = develop_core::git(&self.root);
        if let Some(index) = &self.index_file {
            command.env("GIT_INDEX_FILE", index);
        }
        command
    }

    /// `remote.origin.url` から GitHub の `owner/name` を引く。無ければ None。
    pub fn github_name(&self) -> Option<String> {
        let url = output_text(self.git().args(["config", "--get", "remote.origin.url"])).ok()?;
        github_name_from_url(&url)
    }

    /// index の entry。衝突中の同じ path は 1 つにまとめる。
    pub fn index_entries(&self) -> Result<Vec<Entry>, String> {
        let raw = output_bytes(self.git().args(["ls-files", "--stage", "-z"]))?;
        let mut seen = BTreeSet::new();
        let mut entries = Vec::new();
        for record in raw.split(|b| *b == 0).filter(|r| !r.is_empty()) {
            let record = String::from_utf8_lossy(record);
            let Some((meta, path)) = record.split_once('\t') else {
                return Err(format!("git ls-files の出力を読めません: {record}"));
            };
            let mut fields = meta.split(' ');
            let (Some(mode), Some(oid)) = (fields.next(), fields.next()) else {
                return Err(format!("git ls-files の出力を読めません: {record}"));
            };
            if seen.insert(path.to_owned()) {
                entries.push(Entry {
                    mode: mode.to_owned(),
                    oid: oid.to_owned(),
                    path: path.to_owned(),
                });
            }
        }
        Ok(entries)
    }

    /// head commit の tree にある通常 file と path。index や worktree の状態に依存しない。
    pub fn tree_entries(&self, head: &str) -> Result<Vec<Entry>, String> {
        let head = self.commit_oid(head, "head")?;
        let raw = output_bytes(
            self.git()
                .args(["ls-tree", "-r", "--full-tree", "-z", &head]),
        )?;
        let mut entries = Vec::new();
        for record in raw.split(|b| *b == 0).filter(|r| !r.is_empty()) {
            let record = String::from_utf8_lossy(record);
            let Some((meta, path)) = record.split_once('\t') else {
                return Err(format!("git ls-tree の出力を読めません: {record}"));
            };
            let mut fields = meta.split(' ');
            let (Some(mode), Some(_kind), Some(oid)) =
                (fields.next(), fields.next(), fields.next())
            else {
                return Err(format!("git ls-tree の出力を読めません: {record}"));
            };
            entries.push(Entry {
                mode: mode.to_owned(),
                oid: oid.to_owned(),
                path: path.to_owned(),
            });
        }
        Ok(entries)
    }

    /// base..head の変更 path。base が初回 push の全 0、または取得不能なら最後の commit だけを見る。
    pub fn range_changes(&self, base: &str, head: &str) -> Result<BTreeSet<String>, String> {
        let head = self.commit_oid(head, "head")?;
        if !valid_oid(base) {
            return Err("base は 40 桁または 64 桁の commit ID にしてください".to_owned());
        }
        let base = if base.bytes().all(|byte| byte == b'0') {
            None
        } else {
            self.resolve_commit(base)
        };
        let raw = if let Some(base) = base {
            output_bytes(self.git().args([
                "diff",
                "--name-only",
                "--no-renames",
                "-z",
                &base,
                &head,
            ]))?
        } else if let Some(parent) = self.resolve_commit(&format!("{head}^")) {
            output_bytes(self.git().args([
                "diff",
                "--name-only",
                "--no-renames",
                "-z",
                &parent,
                &head,
            ]))?
        } else {
            output_bytes(self.git().args([
                "diff-tree",
                "--root",
                "--no-commit-id",
                "--name-only",
                "--no-renames",
                "-r",
                "-z",
                &head,
            ]))?
        };
        Ok(raw
            .split(|byte| *byte == 0)
            .filter(|path| !path.is_empty())
            .map(|path| String::from_utf8_lossy(path).into_owned())
            .collect())
    }

    pub(crate) fn commit_oid(&self, oid: &str, label: &str) -> Result<String, String> {
        if !valid_oid(oid) {
            return Err(format!(
                "{label} は 40 桁または 64 桁の commit ID にしてください"
            ));
        }
        self.resolve_commit(oid)
            .ok_or_else(|| format!("{label} commit を読めません: {oid}"))
    }

    fn resolve_commit(&self, rev: &str) -> Option<String> {
        output_text(self.git().args([
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{rev}^{{commit}}"),
        ]))
        .ok()
    }

    /// 呼出し開始時のHEADを固定する。失敗診断にはremoteやGitのstderrを含めない。
    pub fn head_oid(&self) -> Result<String, String> {
        self.resolve_commit("HEAD")
            .ok_or_else(|| "commit link を検査する HEAD commit がありません".to_owned())
    }

    /// parserで構文確認したprefixだけを解決し、固定済みbasisへの包含を採取する。
    /// globalな検査不能とprefixごとの失敗を区別し、credentialを含むstderrは返さない。
    pub fn commit_link_evidence(
        &self,
        prefixes: &BTreeSet<&str>,
        basis: &str,
    ) -> Result<BTreeMap<String, Result<String, String>>, String> {
        if prefixes.is_empty() {
            return Ok(BTreeMap::new());
        }
        // Ask rev-parse about the object database, even when a hexadecimal ref
        // has the same name as a prefix. cat-file alone can resolve that ref.
        let batch = output_text(
            self.git()
                .args(["rev-parse", "--is-shallow-repository"])
                .args(
                    prefixes
                        .iter()
                        .map(|prefix| format!("--disambiguate={prefix}")),
                ),
        )
        .ok();
        let (shallow, objects) = match batch
            .as_deref()
            .map(|out| out.split_once('\n').unwrap_or((out, "")))
        {
            Some((flag @ ("true" | "false"), objects)) => (flag.to_owned(), Some(objects)),
            _ => (
                output_text(self.git().args(["rev-parse", "--is-shallow-repository"]))
                    .map_err(|_| "commit link の shallow 状態を確認できません".to_owned())?,
                None,
            ),
        };
        if shallow != "false" {
            return Err(
                "commit link は shallow repository では検査できません（full historyが必要です）"
                    .to_owned(),
            );
        }
        if basis.len() == 64 {
            return Err("commit link は SHA-256 repository に未対応です".to_owned());
        }
        let basis = self
            .commit_oid(basis, "基準")
            .map_err(|_| "commit link の基準 commit を確認できません".to_owned())?;
        if let Some(evidence) =
            objects.and_then(|out| self.batched_commit_link_evidence(prefixes, &basis, out))
        {
            return Ok(evidence);
        }
        Ok(self.individual_commit_link_evidence(prefixes, &basis))
    }

    fn batched_commit_link_evidence(
        &self,
        prefixes: &BTreeSet<&str>,
        basis: &str,
        objects: &str,
    ) -> Option<BTreeMap<String, Result<String, String>>> {
        let mut candidates = BTreeSet::new();
        for oid in objects.lines() {
            if oid.len() != basis.len() || !valid_oid(oid) {
                return None;
            }
            candidates.insert(oid);
        }
        let resolved: Vec<_> = prefixes
            .iter()
            .map(|&prefix| {
                let mut matching = candidates
                    .range(prefix..)
                    .take_while(|oid| oid.starts_with(prefix));
                let result = match (matching.next(), matching.next()) {
                    (None, _) => Err(COMMIT_LINK_UNKNOWN.to_owned()),
                    (Some(_), Some(_)) => Err(COMMIT_LINK_AMBIGUOUS.to_owned()),
                    (Some(&oid), None) => Ok(oid),
                };
                (prefix, result)
            })
            .collect();
        let oids: Vec<_> = resolved
            .iter()
            .filter_map(|(_, oid)| oid.as_ref().ok().copied())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let commit_types: BTreeMap<_, _> = oids
            .iter()
            .copied()
            .zip(self.batch_commit_types(&oids)?)
            .collect();
        let commits: Vec<_> = commit_types
            .iter()
            .filter_map(|(&oid, &is_commit)| is_commit.then_some(oid))
            .collect();
        let mut outside = BTreeSet::new();
        // The revision walk also emits intermediate commits outside the basis.
        if !commits.is_empty() {
            let output = output_text(
                self.git()
                    .args(["rev-list", "--not", basis, "--not"])
                    .args(commits)
                    .arg("--"),
            )
            .ok()?;
            for oid in output.lines() {
                if oid.len() != basis.len() || !valid_oid(oid) {
                    return None;
                }
                if commit_types.contains_key(oid) {
                    outside.insert(oid.to_owned());
                }
            }
        }
        // A date-skewed history can make rev-list report a true ancestor as outside.
        // Confirm only those candidates, once per resolved OID.
        let confirmed_outside: BTreeMap<_, _> = outside
            .into_iter()
            .map(|oid| {
                let result = self.confirm_commit_link_ancestor(oid.clone(), basis);
                (oid, result)
            })
            .collect();
        Some(
            resolved
                .into_iter()
                .map(|(prefix, oid)| {
                    let evidence = oid.and_then(|oid| {
                        if !commit_types[oid] {
                            Err(COMMIT_LINK_NOT_COMMIT.to_owned())
                        } else if let Some(result) = confirmed_outside.get(oid) {
                            result.clone()
                        } else {
                            Ok(oid.to_owned())
                        }
                    });
                    (prefix.to_owned(), evidence)
                })
                .collect(),
        )
    }

    fn individual_commit_link_evidence(
        &self,
        prefixes: &BTreeSet<&str>,
        basis: &str,
    ) -> BTreeMap<String, Result<String, String>> {
        let resolved: Vec<_> = prefixes
            .iter()
            .map(|&prefix| (prefix, self.resolve_commit_link_prefix(prefix)))
            .collect();
        let oids: Vec<_> = resolved
            .iter()
            .filter_map(|(_, oid)| oid.as_deref().ok())
            .collect();
        let mut commit_types = self
            .batch_commit_types(&oids)
            .unwrap_or_default()
            .into_iter();
        resolved
            .into_iter()
            .map(|(prefix, oid)| {
                let evidence = oid.and_then(|oid| {
                    // 一括で確認できなければ、従来の診断を prefix ごとに返す。
                    let is_commit = match commit_types.next() {
                        Some(is_commit) => is_commit,
                        None => self.is_commit_object(&oid)?,
                    };
                    if !is_commit {
                        return Err(COMMIT_LINK_NOT_COMMIT.to_owned());
                    }
                    self.confirm_commit_link_ancestor(oid, basis)
                });
                (prefix.to_owned(), evidence)
            })
            .collect()
    }

    fn resolve_commit_link_prefix(&self, prefix: &str) -> Result<String, String> {
        let objects = output_text(
            self.git()
                .args(["rev-parse", &format!("--disambiguate={prefix}")]),
        )
        .map_err(|_| "commit link の object を一意に解決できません".to_owned())?;
        let mut objects = objects.lines();
        let oid = objects
            .next()
            .filter(|oid| valid_oid(oid))
            .ok_or_else(|| COMMIT_LINK_UNKNOWN.to_owned())?;
        if objects.next().is_some() {
            return Err(COMMIT_LINK_AMBIGUOUS.to_owned());
        }
        Ok(oid.to_owned())
    }

    fn batch_commit_types(&self, oids: &[&str]) -> Option<Vec<bool>> {
        if oids.is_empty() {
            return Some(Vec::new());
        }
        let mut child = self
            .git()
            .args(["cat-file", "--batch-check=%(objectname) %(objecttype)"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .ok()?;
        let input: String = oids.iter().map(|oid| format!("{oid}\n")).collect();
        let mut stdin = child.stdin.take().expect("piped stdin");
        // 入力が pipe の容量を超えても、出力を同時に読めるようにする。
        let writer = std::thread::spawn(move || stdin.write_all(input.as_bytes()));
        let output = child.wait_with_output();
        writer.join().ok()?.ok()?;
        let output = output.ok()?;
        if !output.status.success() {
            return None;
        }
        parse_batch_commit_types(&output.stdout, oids)
    }

    fn is_commit_object(&self, oid: &str) -> Result<bool, String> {
        let kind = output_text(self.git().args(["cat-file", "-t", oid]))
            .map_err(|_| "commit link の object 型を確認できません".to_owned())?;
        Ok(kind == "commit")
    }

    fn confirm_commit_link_ancestor(&self, oid: String, basis: &str) -> Result<String, String> {
        // The prefix resolved to this full OID and its object type is already checked.
        let out = self
            .git()
            .args(["merge-base", "--is-ancestor", &oid, basis])
            .stderr(Stdio::piped())
            .output()
            .map_err(|_| "commit link の祖先検査を起動できません".to_owned())?;
        match out.status.code() {
            Some(0) => Ok(oid),
            Some(1) => Err(COMMIT_LINK_NOT_ANCESTOR.to_owned()),
            _ => Err(format!(
                "commit link の祖先を確認できません; {}",
                develop_core::process::ChildFailure::from_output(&out)
            )),
        }
    }

    /// blob の本文を `oids` と同じ順に返す。1 回の `git cat-file --batch` で読む。
    pub fn read_blobs(&self, oids: &[&str]) -> Result<Vec<Vec<u8>>, String> {
        if oids.is_empty() {
            return Ok(Vec::new());
        }
        let mut child = self
            .git()
            .args(["cat-file", "--batch"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| format!("git cat-file を起動できません: {error}"))?;
        let input: String = oids.iter().map(|oid| format!("{oid}\n")).collect();
        let mut stdin = child.stdin.take().expect("piped stdin");
        // 出力を読む前に全部書くと pipe が詰まるので、書き込みは別 thread に出す。
        let writer = std::thread::spawn(move || stdin.write_all(input.as_bytes()));
        let mut raw = Vec::new();
        child
            .stdout
            .take()
            .expect("piped stdout")
            .read_to_end(&mut raw)
            .map_err(|error| format!("git cat-file の出力を読めません: {error}"))?;
        let status = child
            .wait()
            .map_err(|error| format!("git cat-file が終わりません: {error}"))?;
        writer
            .join()
            .expect("writer thread")
            .map_err(|error| format!("git cat-file へ書けません: {error}"))?;
        if !status.success() {
            return Err(format!(
                "git cat-file --batch が失敗しました; {}",
                develop_core::process::ChildFailure::from_status(status, None)
            ));
        }
        parse_batch(&raw, oids)
    }

    /// `paths` のうち `.gitignore` などで ignore される path。1 回の `git check-ignore --stdin` で読む。
    pub fn ignored(&self, paths: &BTreeSet<String>) -> Result<BTreeSet<String>, String> {
        if paths.is_empty() {
            return Ok(BTreeSet::new());
        }
        let mut child = self
            .git()
            .args(["check-ignore", "--stdin", "-z"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| format!("git check-ignore を起動できません: {error}"))?;
        let input: Vec<u8> = paths
            .iter()
            .flat_map(|path| path.bytes().chain([0]))
            .collect();
        let mut stdin = child.stdin.take().expect("piped stdin");
        let writer = std::thread::spawn(move || stdin.write_all(&input));
        let mut raw = Vec::new();
        child
            .stdout
            .take()
            .expect("piped stdout")
            .read_to_end(&mut raw)
            .map_err(|error| format!("git check-ignore の出力を読めません: {error}"))?;
        let status = child
            .wait()
            .map_err(|error| format!("git check-ignore が終わりません: {error}"))?;
        writer
            .join()
            .expect("writer thread")
            .map_err(|error| format!("git check-ignore へ書けません: {error}"))?;
        // exit 1 は「どれも ignore されない」。
        if !status.success() && status.code() != Some(1) {
            return Err(format!(
                "git check-ignore が失敗しました; {}",
                develop_core::process::ChildFailure::from_status(status, None)
            ));
        }
        Ok(raw
            .split(|b| *b == 0)
            .filter(|p| !p.is_empty())
            .map(|p| String::from_utf8_lossy(p).into_owned())
            .collect())
    }

    /// staged で変わった path（追加・変更・削除。rename は削除と追加の 2 つに分ける）。
    pub fn staged_changes(&self) -> Result<BTreeSet<String>, String> {
        let raw = output_bytes(self.git().args([
            "diff",
            "--cached",
            "--name-only",
            "--no-renames",
            "-z",
        ]))?;
        Ok(raw
            .split(|b| *b == 0)
            .filter(|p| !p.is_empty())
            .map(|p| String::from_utf8_lossy(p).into_owned())
            .collect())
    }
}

fn valid_oid(oid: &str) -> bool {
    (oid.len() == 40 || oid.len() == 64) && oid.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn parse_batch_commit_types(stdout: &[u8], oids: &[&str]) -> Option<Vec<bool>> {
    let mut lines = std::str::from_utf8(stdout)
        .ok()?
        .strip_suffix('\n')?
        .split('\n');
    let types = oids
        .iter()
        .map(|&expected| {
            let (oid, kind) = lines.next()?.split_once(' ')?;
            if oid != expected {
                return None;
            }
            match kind {
                "commit" => Some(true),
                "tree" | "blob" | "tag" => Some(false),
                _ => None,
            }
        })
        .collect::<Option<Vec<_>>>()?;
    lines.next().is_none().then_some(types)
}

fn validate_index_file(root: &Path, path: &Path) -> Result<PathBuf, String> {
    let resolved = std::fs::canonicalize(path)
        .map_err(|error| format!("明示 index を読み取れません: {}: {error}", path.display()))?;
    if !resolved.is_file() {
        return Err(format!(
            "明示 index は通常 file である必要があります: {}",
            path.display()
        ));
    }
    let git_dir = output_text(develop_core::git(root).args(["rev-parse", "--absolute-git-dir"]))?;
    let git_dir = std::fs::canonicalize(&git_dir)
        .map_err(|error| format!("git dir を確認できません: {git_dir}: {error}"))?;
    if !resolved.starts_with(&git_dir) {
        return Err(format!(
            "明示 index は現在 worktree の git dir の下にある必要があります: {}",
            path.display()
        ));
    }
    // Git for Windows は canonicalize の verbatim の path（\\?\C:\…）を GIT_INDEX_FILE で読めない。
    Ok(develop_core::portable::without_verbatim_prefix(resolved))
}

fn parse_batch(raw: &[u8], oids: &[&str]) -> Result<Vec<Vec<u8>>, String> {
    let mut blobs = Vec::with_capacity(oids.len());
    let mut offset = 0;
    for oid in oids {
        let header_end = raw[offset..]
            .iter()
            .position(|b| *b == b'\n')
            .map(|at| offset + at)
            .ok_or_else(|| format!("git cat-file の header がありません: {oid}"))?;
        let header = String::from_utf8_lossy(&raw[offset..header_end]);
        let size = header
            .strip_prefix(&format!("{oid} blob "))
            .and_then(|size| size.parse::<usize>().ok())
            .ok_or_else(|| format!("git cat-file が blob を返しません: {header}"))?;
        let start = header_end + 1;
        let end = start + size;
        if raw.get(end) != Some(&b'\n') {
            return Err(format!("git cat-file の本文が途切れています: {oid}"));
        }
        blobs.push(raw[start..end].to_vec());
        offset = end + 1;
    }
    Ok(blobs)
}

/// `https://github.com/o/n(.git)`、`git@github.com:o/n(.git)`、`ssh://git@github.com/o/n` から `o/n`。
pub fn github_name_from_url(url: &str) -> Option<String> {
    develop_core::github_repo(url)
}

fn output_bytes(command: &mut Command) -> Result<Vec<u8>, String> {
    let out = command
        .stderr(Stdio::piped())
        .output()
        .map_err(|error| format!("git を起動できません: {error}"))?;
    if !out.status.success() {
        return Err(format!(
            "git が失敗しました: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(out.stdout)
}

fn output_text(command: &mut Command) -> Result<String, String> {
    let bytes = output_bytes(command)?;
    Ok(String::from_utf8_lossy(&bytes).trim().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn github_names_from_remote_urls() {
        for url in [
            "https://github.com/owner/sample.git",
            "https://github.com/owner/sample",
            "git@github.com:owner/sample.git",
            "ssh://git@github.com/owner/sample.git",
            "https://x-access-token:t@github.com/owner/sample/",
        ] {
            assert_eq!(
                github_name_from_url(url).as_deref(),
                Some("owner/sample"),
                "{url}"
            );
        }
        assert_eq!(github_name_from_url("https://example.com/a/b"), None);
        assert_eq!(
            github_name_from_url("https://notgithub.com/owner/repo"),
            None
        );
        let token = github_name_from_url("https://x-access-token:secret@github.com/o/n")
            .expect("token url");
        assert_eq!(token, "o/n");
        assert!(!token.contains("secret"));
        assert_eq!(
            github_name_from_url("https://github.com/owner/repo/extra"),
            None
        );
    }

    #[test]
    fn batch_output_is_split_by_declared_size() {
        let raw = b"aa blob 3\nx\ny\nbb blob 0\n\n";
        assert_eq!(
            parse_batch(raw, &["aa", "bb"]).expect("parse"),
            [b"x\ny".to_vec(), Vec::new()]
        );
        assert!(parse_batch(b"aa missing\n", &["aa"]).is_err());
    }

    #[test]
    fn batch_commit_types_match_the_requested_objects_in_order() {
        assert_eq!(
            parse_batch_commit_types(
                b"aa commit\nbb blob\ncc tree\ndd tag\n",
                &["aa", "bb", "cc", "dd"]
            ),
            Some(vec![true, false, false, false])
        );
    }

    #[test]
    fn incomplete_or_mismatched_batch_commit_types_require_individual_checks() {
        for raw in [
            b"aa commit\n".as_slice(),
            b"aa commit\nbb missing\n",
            b"bb commit\naa blob\n",
            b"aa commit\nbb blob\ncc tree\n",
            b"aa commit\nbb blob",
        ] {
            assert_eq!(parse_batch_commit_types(raw, &["aa", "bb"]), None);
        }
    }
}
