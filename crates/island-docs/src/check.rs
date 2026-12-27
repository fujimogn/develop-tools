//! 検査の組み立て: snapshot を作り、link・容量上限・各検査項目（[`crate::rules`]）を検査し、
//! `--staged` / `--range` なら変わった path に絞る。

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::LazyLock;

use develop_core::{develop_tools_manifest, managed_block};
use regex::Regex;

use crate::constants::{
    CHANGELOG_PATH, ISLAND_BLOCK_PATH, MARKDOWN_EXTENSION, RETIRED_REGISTRY_PATH, SCOPE_COPY_PATH,
    SCOPE_COPY_PATH_DOT_CONFIG, SCRIPT_REFERENCE_CONTEXT_EXCLUSIONS,
    SCRIPT_REFERENCE_HISTORICAL_EXTRA, ScopeTable, TODO_PATH, allows_host_path_links,
    byte_limits_for, is_link_source, is_retired_historical, matches_prefix,
};
use crate::git::{Entry, Repo};
use crate::links::{self, BrokenLink, Snapshot};
use crate::records::FindingKind;
use crate::rules::{Profile, Rule, RuleFinding};
use crate::{adr, docs, emoji, openspec, path_refs, python, records, retired};

/// 見る範囲。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mode {
    /// index の全文書。
    Tracked,
    /// staged で変わった path に関わるものだけ（pre-commit）。
    Staged,
    /// 2 commit 間で変わった path に関わるものだけ（CI）。
    Range { base: String, head: String },
}

/// 検査の入力。git から作るが、検査自体は git に触れない。
#[derive(Debug, Default)]
pub struct Input {
    pub profile: Profile,
    /// tracked の `.py`。
    pub python: Vec<String>,
    /// Python を置いてよい path の宣言。
    pub python_allowed: Vec<String>,
    /// GitHub の `owner/name`。定数表の repo 行を選ぶ。
    pub repo: Option<String>,
    pub snapshot: Snapshot,
    pub changelog_stamp: bool,
    pub changelog_from_git_log: bool,
    pub changelog_format: develop_tools_manifest::ChangelogFormat,
    pub changelog_language: develop_tools_manifest::NotesLanguage,
    /// prefixごとの固定基準commitへの包含証拠（full OIDまたは安全な診断）。
    pub changelog_commits: BTreeMap<String, Result<String, String>>,
    /// 容量上限の対象 path の byte 数。
    pub sizes: BTreeMap<String, usize>,
    /// Markdown 以外で本文を読む file（退役語の registry）。
    pub data: BTreeMap<String, Vec<u8>>,
    /// `--staged` / `--range` のときの変わった path。`None` は全体。
    pub changed: Option<BTreeSet<String>>,
    /// 本文の path の照合結果（git が ignore する path を外した後）。`None` は [`path_refs`] がその場で
    /// 照合する（git の無い入力）。
    pub path_references: Option<Vec<path_refs::PathReference>>,
}

/// 見つかった問題 1 件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Finding {
    Link(BrokenLink),
    ScriptReference {
        path: String,
        line: usize,
        problem: String,
    },
    NotUtf8 {
        path: String,
    },
    OverLimit {
        path: String,
        bytes: usize,
        max_bytes: usize,
    },
    ResidentAnnotation {
        path: String,
        line: usize,
    },
    Rule(RuleFinding),
}

impl fmt::Display for Finding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ScriptReference {
                path,
                line,
                problem,
            } => write!(f, "{path}:{line}: [script] {problem}"),
            Self::Link(link) => write!(
                f,
                "{}:{}: {} -> {}",
                link.source, link.line, link.problem, link.target
            ),
            Self::NotUtf8 { path } => write!(f, "{path}: UTF-8 として読めません"),
            Self::OverLimit {
                path,
                bytes,
                max_bytes,
            } => write!(f, "{path}: 容量上限を超えています {bytes}B > {max_bytes}B"),
            Self::ResidentAnnotation { path, line } => write!(
                f,
                "{path}:{line}: [resident-annotation] 常駐文書の決定日・決定者の注記は記録文書へ移してください"
            ),
            Self::Rule(finding) => finding.fmt(f),
        }
    }
}

/// 検査結果。`checked` は link を検査した文書の数。
#[derive(Debug, Default)]
pub struct Outcome {
    pub findings: Vec<Finding>,
    pub warnings: Vec<Finding>,
    pub checked: usize,
}

/// `entries`（index か commit tree）から scope 表の写しの entry を選ぶ。
/// 新旧どちらか片方の通常 file だけを受け、`Ok(None)` はどちらも無い。
/// 両方ある（bytes が同じでも）、または候補が通常 file でないときは、他方へ進まず失敗する。
pub fn select_scope_copy(entries: &[Entry]) -> Result<Option<&Entry>, String> {
    let found: Vec<&Entry> = [SCOPE_COPY_PATH_DOT_CONFIG, SCOPE_COPY_PATH]
        .into_iter()
        .filter_map(|path| entries.iter().find(|entry| entry.path == path))
        .collect();
    if let [new, old] = found[..] {
        return Err(format!(
            "scope 表の写しが {} と {} の両方にあります（片方だけにしてください）",
            new.path, old.path
        ));
    }
    match found.first() {
        Some(entry) if !entry.is_regular_file() => Err(format!(
            "{} は通常 file ではありません（mode {}。symlink は受けません）",
            entry.path, entry.mode
        )),
        other => Ok(other.copied()),
    }
}

/// `entries`（index か commit tree）にある scope 表の写しを読む。写しが無ければ失敗する。
pub fn scope_table(repo: &Repo, entries: &[Entry]) -> Result<ScopeTable, String> {
    let selected = select_scope_copy(entries)?;
    let copy = selected
        .map(|entry| repo.read_blobs(&[&entry.oid]))
        .transpose()?
        .and_then(|mut blobs| blobs.pop());
    ScopeTable::from_copy_at(
        repo.root(),
        selected.map_or(SCOPE_COPY_PATH, |entry| entry.path.as_str()),
        copy.as_deref(),
    )
}

/// `repo` の index を読んで検査する。
pub fn run(repo: &Repo, mut mode: Mode) -> Result<Outcome, String> {
    // snapshotの読取りより前に固定する。unbornはlink無しなら従来どおり許す。
    let basis = match &mut mode {
        Mode::Range { head, .. } => {
            *head = repo.commit_oid(head, "head")?;
            Ok(head.clone())
        }
        _ => repo.head_oid(),
    };
    let changed = match &mode {
        Mode::Tracked => None,
        Mode::Staged => Some(repo.staged_changes()?),
        Mode::Range { base, head } => Some(repo.range_changes(base, head)?),
    };
    if changed.as_ref().is_some_and(BTreeSet::is_empty) {
        return Ok(Outcome::default());
    }
    let entries = match &mode {
        Mode::Range { head, .. } => repo.tree_entries(head)?,
        _ => repo.index_entries()?,
    };
    let scopes = scope_table(repo, &entries)?;
    let github = repo.github_name();
    scopes.validate_docs_repo(github.as_deref())?;
    crate::constants::initialize_scopes(scopes)?;
    let limit_paths: BTreeSet<&str> = byte_limits_for(github.as_deref())
        .map(|limit| limit.path)
        .collect();
    let mut input = Input {
        repo: github.clone(),
        changed,
        ..Input::default()
    };
    // CHANGELOG のない旧設定だけの repo は従来どおり無視する。
    // 新しい profile の宣言元は canonical manifest だけであり、写しは持たない。
    let manifest = if entries.iter().any(|entry| {
        entry.path == crate::constants::CHANGELOG_PATH || entry.path == develop_tools_manifest::PATH
    }) {
        develop_tools_manifest::locate_in(|path| {
            Ok(entries.iter().any(|entry| entry.path == path))
        })?
    } else {
        None
    };
    if let Some(path) = manifest
        && entries
            .iter()
            .any(|entry| entry.path == path && !entry.is_regular_file())
    {
        return Err(format!("{path}: manifest は通常の file にしてください"));
    }
    let mut to_read = Vec::new();
    for entry in &entries {
        if python::is_source(&entry.path) {
            input.python.push(entry.path.clone());
        }
        let wanted = entry.path.ends_with(MARKDOWN_EXTENSION)
            || is_package_path(&entry.path)
            || limit_paths.contains(entry.path.as_str())
            || entry.path == RETIRED_REGISTRY_PATH
            || path_refs::is_cargo_manifest(&entry.path)
            || manifest == Some(entry.path.as_str());
        if wanted && entry.is_regular_file() {
            to_read.push(entry);
        } else {
            input.snapshot.add_path(&entry.path);
        }
    }
    let oids: Vec<&str> = to_read.iter().map(|entry| entry.oid.as_str()).collect();
    for (entry, bytes) in to_read.iter().zip(repo.read_blobs(&oids)?) {
        if manifest == Some(entry.path.as_str()) {
            let value = serde_json::from_slice(&bytes)
                .map_err(|error| format!("{}: {error}", entry.path))?;
            let declared = develop_tools_manifest::declaration(&value)
                .map_err(|error| format!("{}: {error}", entry.path))?;
            input.profile = Profile::from_name(declared.docs_profile.as_deref())
                .map_err(|error| format!("{}: {error}", entry.path))?;
            input.changelog_stamp = declared.changelog_stamp;
            input.python_allowed.clone_from(&declared.python_allowed);
            input.changelog_from_git_log = declared.changelog_from_git_log;
            input.changelog_format = declared.changelog_format;
            input.changelog_language = declared.changelog_language();
        }
        if limit_paths.contains(entry.path.as_str()) {
            input
                .sizes
                .insert(entry.path.clone(), limited_bytes(&entry.path, &bytes));
        }
        if entry.path.ends_with(MARKDOWN_EXTENSION) {
            input.snapshot.add_markdown(&entry.path, bytes);
        } else {
            input.snapshot.add_path(&entry.path);
            if path_refs::is_cargo_manifest(&entry.path) {
                input.data.insert(entry.path.clone(), bytes);
            } else if entry.path == RETIRED_REGISTRY_PATH || is_package_path(&entry.path) {
                if is_package_path(&entry.path) {
                    serde_json::from_slice::<serde_json::Value>(&bytes).map_err(|error| {
                        format!("{}: package.json が不正です: {error}", entry.path)
                    })?;
                }
                input.data.insert(entry.path.clone(), bytes);
            }
        }
    }
    let prefixes: BTreeSet<&str> = input
        .snapshot
        .markdown()
        .filter(|(path, _)| {
            input.profile.includes(Rule::Changelog) && *path == crate::constants::CHANGELOG_PATH
        })
        .filter_map(|(_, text)| text.ok())
        .flat_map(records::changelog_commit_links)
        .filter_map(|(_, link)| link.ok().map(|link| link.sha))
        .collect();
    if !prefixes.is_empty() {
        let evidence = basis
            .as_ref()
            .map_err(Clone::clone)
            .and_then(|basis| repo.commit_link_evidence(&prefixes, basis));
        input.changelog_commits = match evidence {
            Ok(evidence) => evidence,
            Err(problem) => prefixes
                .into_iter()
                .map(|prefix| (prefix.to_owned(), Err(problem.clone())))
                .collect(),
        };
    }
    // 報告しない参照（--staged / --range で変わっていない path だけに関わる物）は ignore を問い合わせない。
    // 問い合わせは git を 1 回起動するので、変わった文書に欠落が無い commit では起動しない。
    // 規則の組が照合しない repo（public-independent）では走らせない。
    if input.profile.includes(Rule::PathReference) {
        let mut found = path_refs::scan(&input);
        if let Some(changed) = &input.changed {
            found.retain(|reference| {
                let finding = &reference.finding;
                touches(changed, &finding.path)
                    || finding.related.iter().any(|p| touches(changed, p))
            });
        }
        // git が判定できない path（symlink の先など）があっても検査全体は止めず、warning に留める。
        let ignored = repo.ignored(&path_refs::ignore_queries(&found)).ok();
        input.path_references = Some(path_refs::without_ignored(found, ignored.as_ref()));
    } else {
        input.path_references = Some(Vec::new());
    }
    let record_layout_kind = if mode == Mode::Staged {
        FindingKind::Warning
    } else {
        FindingKind::Error
    };
    Ok(evaluate_with_record_layout_kind(&input, record_layout_kind))
}

/// 容量上限と比べる byte 数。対応する BEGIN / END で囲まれた管理区画を除く。
pub fn limited_bytes(path: &str, bytes: &[u8]) -> usize {
    if path != ISLAND_BLOCK_PATH {
        return bytes.len();
    }
    let block = managed_block::managed_range(managed_block::AGENTS_MD, bytes)
        .ok()
        .flatten();
    bytes.len() - block.map_or(0, |range| range.len())
}

/// 入力を検査する。
pub fn evaluate(input: &Input) -> Outcome {
    evaluate_with_record_layout_kind(input, FindingKind::Error)
}

fn evaluate_with_record_layout_kind(input: &Input, record_layout_kind: FindingKind) -> Outcome {
    let repo = input.repo.as_deref();
    let touched = |path: &str| input.changed.as_ref().is_none_or(|c| touches(c, path));

    let mut findings = Vec::new();
    let mut warnings = Vec::new();
    let mut sources = Vec::new();
    let mut duplicate_anchors = Vec::new();
    for (path, text) in input.snapshot.markdown() {
        if !is_link_source(repo, path) {
            continue;
        }
        match text {
            Ok(text) => {
                sources.push(path);
                if touched(path) {
                    duplicate_anchors.extend(links::duplicate_anchor_findings(path, text));
                }
            }
            Err(_) if touched(path) => findings.push(Finding::NotUtf8 {
                path: path.to_owned(),
            }),
            Err(_) => {}
        }
    }
    let checked = sources.len();
    for link in links::check(&input.snapshot, sources, allows_host_path_links(repo)) {
        let relevant = touched(&link.source) || link.resolved.as_deref().is_some_and(touched);
        if relevant {
            findings.push(Finding::Link(link));
        }
    }

    if input.profile.script_references() {
        findings.extend(check_script_references(input));
    }

    for limit in byte_limits_for(repo) {
        let Some(bytes) = input.sizes.get(limit.path) else {
            continue;
        };
        if *bytes > limit.max_bytes && touched(limit.path) {
            let target = if record_layout_kind == FindingKind::Warning
                && matches!(limit.path, TODO_PATH | CHANGELOG_PATH)
            {
                &mut warnings
            } else {
                &mut findings
            };
            target.push(Finding::OverLimit {
                path: limit.path.to_owned(),
                bytes: *bytes,
                max_bytes: limit.max_bytes,
            });
        }
    }

    let as_error = |finding| (FindingKind::Error, finding);
    let before_records: [fn(&Input) -> Vec<RuleFinding>; 3] =
        [docs::check, adr::check, openspec::check];
    let after_records: [fn(&Input) -> Vec<RuleFinding>; 3] =
        [emoji::check, retired::check, python::check];
    // 本文の path は、この差分が消した・動かした path を指すときだけ error にする。それ以外（前からの
    // 欠落、他 repo の path の書き方、--tracked）は warning にして、版を上げた子 repo を止めない。
    // 撤去・否定を説明する行と、ignore を判定できなかった参照も warning。
    let path_kind = |reference: &path_refs::PathReference| match &input.changed {
        Some(changed)
            if reference.may_fail
                && reference
                    .finding
                    .related
                    .iter()
                    .any(|path| touches(changed, path)) =>
        {
            FindingKind::Error
        }
        _ => FindingKind::Warning,
    };
    let diagnostics = before_records
        .into_iter()
        .flat_map(|rule| rule(input))
        .map(as_error)
        .chain(duplicate_anchors.into_iter().map(as_error))
        .chain(records::diagnostics(input, record_layout_kind))
        .chain(
            after_records
                .into_iter()
                .flat_map(|rule| rule(input))
                .map(as_error),
        )
        .chain(
            path_refs::check(input)
                .into_iter()
                .map(|reference| (path_kind(&reference), reference.finding)),
        )
        .chain(
            openspec::archive_candidates(input)
                .into_iter()
                .map(|finding| (FindingKind::Warning, finding)),
        );
    for (kind, finding) in diagnostics {
        let relevant = touched(&finding.path) || finding.related.iter().any(|p| touched(p));
        if relevant && input.profile.includes(finding.rule) {
            match kind {
                FindingKind::Error => findings.push(Finding::Rule(finding)),
                FindingKind::Warning => warnings.push(Finding::Rule(finding)),
            }
        }
    }
    findings.extend(resident_annotation_findings(input));
    Outcome {
        findings,
        warnings,
        checked,
    }
}

/// 起動計測と同じ profile 表と import 行の抽出を使い、index 内の import をたどる。
/// HOME や未 staged の本文は参照しない。解決は index と links のまま。
fn resident_annotation_findings(input: &Input) -> Vec<Finding> {
    use develop_core::resident_docs::{RULES, import_target};
    let documents: BTreeMap<_, _> = input
        .snapshot
        .markdown()
        .filter_map(|(path, text)| text.ok().map(|text| (path, text)))
        .collect();
    let mut resident = BTreeSet::new();
    let mut imports = BTreeSet::new();
    for rule in RULES {
        for path in documents.keys().copied() {
            let direct = rule
                .chain_docs
                .iter()
                .any(|name| path == *name || path.ends_with(&format!("/{name}")))
                || rule.local_docs.contains(&path);
            let rule_file = rule.rule_dirs.iter().any(|dir| {
                path.strip_prefix(dir)
                    .is_some_and(|tail| tail.starts_with('/') && !tail[1..].contains('/'))
            });
            if direct || rule_file {
                resident.insert(path.to_owned());
            }
            if direct && rule.expand_imports {
                imports.insert(path.to_owned());
            }
        }
    }
    let mut visited = BTreeSet::new();
    while let Some(path) = imports.pop_first() {
        if !visited.insert(path.clone()) {
            continue;
        }
        let Some(text) = documents.get(path.as_str()) else {
            continue;
        };
        for line in text.lines() {
            let Some(target) = import_target(line) else {
                continue;
            };
            if let links::Resolution::Local { path: imported, .. } = links::resolve(&path, target)
                && documents.contains_key(imported.as_str())
            {
                resident.insert(imported.clone());
                imports.insert(imported);
            }
        }
    }
    let mut findings = Vec::new();
    for path in resident {
        // 記録への import があっても履歴の注記は検査しない。
        if path == crate::constants::TODO_PATH
            || path == crate::constants::CHANGELOG_PATH
            || crate::constants::is_nonresident_record_path(&path)
            || path.starts_with(&format!("{}/", crate::constants::ADR_DIR))
        {
            continue;
        }
        if input
            .changed
            .as_ref()
            .is_some_and(|changed| !touches(changed, &path))
        {
            continue;
        }
        if let Some(text) = documents.get(path.as_str()) {
            for (line, text) in text.lines().enumerate() {
                if RESIDENT_ANNOTATION.find_iter(text).any(|note| {
                    !(note.as_str().starts_with('(') && text[..note.start()].ends_with(']'))
                        && RESIDENT_NOTE_CONTENT.is_match(note.as_str())
                }) {
                    findings.push(Finding::ResidentAnnotation {
                        path: path.clone(),
                        line: line + 1,
                    });
                }
            }
        }
    }
    findings
}

static RESIDENT_ANNOTATION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[（(][^（）()\r\n]*[）)]").unwrap());

// Recognize decision notes already present in older documents as well as the current owner form.
static RESIDENT_NOTE_CONTENT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?:^|[^0-9])(?:",
        r"[0-9]{4}[-/](?:0?[1-9]|1[0-2])[-/](?:0?[1-9]|[12][0-9]|3[01])|",
        r"[0-9]{4}年(?:0?[1-9]|1[0-2])月(?:0?[1-9]|[12][0-9]|3[01])日|",
        r"(?:0[1-9]|1[0-2])[-/](?:0[1-9]|[12][0-9]|3[01])",
        r")(?:[^0-9]|$)|(?:owner|藤井)[ \t]*決定"
    ))
    .unwrap()
});

fn is_package_path(path: &str) -> bool {
    path == "package.json"
        || ["apps/", "packages/"].iter().any(|prefix| {
            path.strip_prefix(prefix)
                .and_then(|rest| rest.split_once('/'))
                .is_some_and(|(name, file)| !name.is_empty() && file == "package.json")
        })
}

static BUN_RUN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bbun[ \t]+run[ \t]+").unwrap());
static SCRIPT_PATH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"\b(sh|bash|bun)[ \t]+(?:run[ \t]+)?["']?((?:\./)?scripts/[^\s`"']+)"#).unwrap()
});
static WORD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?:"[^"]*"|'[^']*'|[^\s`]+)"#).unwrap());
static CD_WORKSPACE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\bcd\s+((?:apps|packages)/[^\s;&]+)\s*&&\s*$").unwrap());

fn placeholder(word: &str) -> bool {
    word.contains(['<', '>', '$', '*']) || word.contains("...")
}

fn command_word(word: &str) -> &str {
    word.trim_start_matches(['`', '\'', '"', '（', '('])
        .trim_end_matches(['`', '\'', '"', '）', ')', '.', ',', ';', '。'])
}

/// 行のその位置より前に、他の repo の話だと明示する語があるか。
pub(crate) fn external_repo_context(prefix: &str) -> bool {
    ["子 repo", "子repo", "他 repo", "他repo", "配布する"]
        .iter()
        .any(|word| prefix.contains(word))
}

fn source_workspace(source: &str, packages: &BTreeMap<&str, BTreeSet<String>>) -> Option<String> {
    let (kind, rest) = source.split_once('/')?;
    if kind != "apps" && kind != "packages" {
        return None;
    }
    let (name, _) = rest.split_once('/')?;
    let workspace = format!("{kind}/{name}");
    packages
        .contains_key(format!("{workspace}/package.json").as_str())
        .then_some(workspace)
}

fn check_script_references(input: &Input) -> Vec<Finding> {
    if !input.data.contains_key("package.json") {
        return Vec::new();
    }
    let mut packages = BTreeMap::new();
    let mut names = BTreeMap::new();
    for (path, bytes) in input.data.iter().filter(|(path, _)| is_package_path(path)) {
        let Ok(pkg) = serde_json::from_slice::<serde_json::Value>(bytes) else {
            continue;
        };
        let scripts: BTreeSet<String> = pkg
            .get("scripts")
            .and_then(serde_json::Value::as_object)
            .map(|scripts| scripts.keys().cloned().collect())
            .unwrap_or_default();
        if path != "package.json" {
            let workspace = path.strip_suffix("/package.json").unwrap();
            if let Some(name) = pkg.get("name").and_then(serde_json::Value::as_str) {
                names.insert(name.to_owned(), workspace.to_owned());
            }
        }
        packages.insert(path.as_str(), scripts);
    }
    if !packages.contains_key("package.json") {
        return Vec::new();
    }

    let changed = input.changed.as_ref();
    let tracked: BTreeSet<&str> = input.snapshot.files().collect();
    let mut findings = Vec::new();
    for (source, text) in input.snapshot.markdown() {
        let repo = input.repo.as_deref();
        if is_retired_historical(repo, source)
            || matches_prefix(SCRIPT_REFERENCE_HISTORICAL_EXTRA, repo, source)
            || matches_prefix(SCRIPT_REFERENCE_CONTEXT_EXCLUSIONS, repo, source)
            || !is_link_source(input.repo.as_deref(), source)
        {
            continue;
        }
        let Ok(text) = text else { continue };
        let source_workspace = source_workspace(source, &packages);
        let mut missing_paths = BTreeSet::new();
        for (index, line) in text.lines().enumerate() {
            let line_number = index + 1;
            for match_ in SCRIPT_PATH.captures_iter(line) {
                if external_repo_context(&line[..match_.get(0).unwrap().start()]) {
                    continue;
                }
                let raw = match_.get(2).unwrap().as_str();
                if placeholder(raw) {
                    continue;
                }
                let path = command_word(raw)
                    .strip_prefix("./")
                    .unwrap_or(command_word(raw));
                if match_.get(1).unwrap().as_str() == "bun" && !path.ends_with(".ts") {
                    continue;
                }
                let workspace_path = source_workspace
                    .as_deref()
                    .map(|workspace| format!("{workspace}/{path}"));
                let target = workspace_path
                    .as_deref()
                    .filter(|target| tracked.contains(*target))
                    .unwrap_or(path);
                if !tracked.contains(target)
                    && (relevant(changed, source, path)
                        || workspace_path.as_deref().is_some_and(|workspace_path| {
                            relevant(changed, source, workspace_path)
                        }))
                    && missing_paths.insert(path.to_owned())
                {
                    findings.push(Finding::ScriptReference {
                        path: source.to_owned(),
                        line: line_number,
                        problem: format!("script path が tracked にありません -> {path}"),
                    });
                }
            }
            for match_ in BUN_RUN.find_iter(line) {
                if external_repo_context(&line[..match_.start()]) {
                    continue;
                }
                let rest = &line[match_.end()..];
                let words: Vec<&str> = WORD.find_iter(rest).map(|word| word.as_str()).collect();
                let mut workspace: Option<String> = None;
                let mut unknown_workspace = None;
                let mut script = None;
                let mut skip = false;
                let mut source_fallback = false;
                let mut index = 0;
                while index < words.len() {
                    let raw = words[index];
                    let word = command_word(raw);
                    if word.starts_with("--filter") || word.starts_with("--cwd") {
                        let value = if let Some((_, value)) = raw.split_once('=') {
                            value
                        } else {
                            index += 1;
                            words.get(index).copied().unwrap_or("")
                        };
                        if placeholder(value) {
                            skip = true;
                            break;
                        }
                        let value = command_word(value);
                        if word.starts_with("--filter") {
                            workspace = names.get(value).cloned();
                            if workspace.is_none() {
                                unknown_workspace = Some(value.to_owned());
                            }
                        } else {
                            workspace = Some(value.trim_prefix("./").to_owned());
                        }
                    } else if !word.starts_with("--") {
                        script = Some(word);
                        break;
                    }
                    index += 1;
                }
                let Some(script) = script else { continue };
                if skip
                    || placeholder(script)
                    || script.contains(['/', '|', '\\', '。'])
                    || script.starts_with('-')
                {
                    continue;
                }
                if let Some(name) = unknown_workspace {
                    if relevant(changed, source, "package.json")
                        || changed
                            .is_some_and(|paths| paths.iter().any(|path| is_package_path(path)))
                    {
                        findings.push(Finding::ScriptReference {
                            path: source.to_owned(),
                            line: line_number,
                            problem: format!("workspace script がありません -> {name}:{script}"),
                        });
                    }
                    continue;
                }
                if workspace.is_none() {
                    workspace = CD_WORKSPACE
                        .captures(&line[..match_.start()])
                        .map(|capture| capture[1].to_owned());
                }
                if workspace.is_none()
                    && !packages
                        .get("package.json")
                        .is_some_and(|scripts| scripts.contains(script))
                {
                    workspace = source_workspace.clone();
                    source_fallback = workspace.is_some();
                }
                let package_path = workspace.as_ref().map_or_else(
                    || "package.json".to_owned(),
                    |path| format!("{path}/package.json"),
                );
                if !packages
                    .get(package_path.as_str())
                    .is_some_and(|scripts| scripts.contains(script))
                    && (relevant(changed, source, &package_path)
                        || (source_fallback && relevant(changed, source, "package.json")))
                {
                    let name = workspace
                        .map_or_else(|| script.to_owned(), |path| format!("{path}:{script}"));
                    findings.push(Finding::ScriptReference {
                        path: source.to_owned(),
                        line: line_number,
                        problem: format!("bun run script がありません -> {name}"),
                    });
                }
            }
        }
    }
    findings
}

fn relevant(changed: Option<&BTreeSet<String>>, source: &str, target: &str) -> bool {
    changed.is_none_or(|changed| touches(changed, source) || touches(changed, target))
}

/// `path` 自身か、`path` を dir とする path が変わったか。
fn touches(changed: &BTreeSet<String>, path: &str) -> bool {
    if changed.contains(path) {
        return true;
    }
    let prefix = format!("{path}/");
    changed
        .range(prefix.clone()..)
        .next()
        .is_some_and(|next| next.starts_with(&prefix))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(files: &[(&str, &str)], changed: Option<&[&str]>) -> Input {
        let mut input = Input::default();
        for (path, text) in files {
            input.snapshot.add_markdown(path, text.as_bytes().to_vec());
        }
        input.changed = changed.map(|c| c.iter().map(|p| (*p).to_owned()).collect());
        input
    }

    /// link と容量上限だけ（検査項目の結果は各 module のテストが見る）。
    fn sources(outcome: &Outcome) -> Vec<String> {
        outcome
            .findings
            .iter()
            .filter(|finding| !matches!(finding, Finding::Rule(_)))
            .map(ToString::to_string)
            .collect()
    }

    #[test]
    fn staged_reports_links_from_changed_sources_and_into_changed_targets() {
        let files = [
            ("a.md", "[b](b.md#gone)\n"),
            ("b.md", "# kept\n"),
            ("c.md", "[x](missing.md)\n"),
        ];
        // b.md の見出しを書き換えた commit: a.md は触っていないが、link が切れるので報告する。
        let outcome = evaluate(&input(&files, Some(&["b.md"])));
        assert_eq!(
            sources(&outcome),
            ["a.md:1: リンク先に見出しがありません -> b.md#gone"]
        );
        // 全体なら c.md の既存の切れも出る。
        assert_eq!(sources(&evaluate(&input(&files, None))).len(), 2);
    }

    #[test]
    fn staged_reports_links_into_a_removed_directory() {
        let files = [("a.md", "[d](docs/)\n")];
        let outcome = evaluate(&input(&files, Some(&["docs/x.md"])));
        assert_eq!(
            sources(&outcome),
            ["a.md:1: リンク先が tracked にありません -> docs/"]
        );
    }

    #[test]
    fn limits_come_from_the_island_table_for_the_repo() {
        let mut limited = input(&[], None);
        limited.repo = Some("example/home".to_owned());
        limited.sizes.insert("home/AGENTS.md".to_owned(), 12_001);
        limited.sizes.insert("TODO.md".to_owned(), 36_000);
        assert_eq!(
            sources(&evaluate(&limited)),
            ["home/AGENTS.md: 容量上限を超えています 12001B > 12000B"]
        );
        // 表に example/home の行しか無い path は、他の repo では上限の対象外。
        limited.repo = Some("owner/other".to_owned());
        assert!(sources(&evaluate(&limited)).is_empty());
    }

    /// `--staged` は検査項目も変わった path（と関係する path）に絞る。
    #[test]
    fn staged_rule_findings_follow_the_changed_and_related_paths() {
        let files = [
            ("docs/README.md", "# d\n"),
            ("docs/a.md", "# a\n"),
            ("TODO.md", "# TODO\n- [x] **済**\n"),
        ];
        let rules = |changed: &[&str]| -> Vec<String> {
            evaluate(&input(&files, Some(changed)))
                .findings
                .iter()
                .filter_map(|finding| match finding {
                    Finding::Rule(rule) => Some(format!("{}:{}", rule.rule.label(), rule.path)),
                    _ => None,
                })
                .collect()
        };
        assert!(rules(&["docs/README.md"]).is_empty());
        assert_eq!(rules(&["TODO.md"]), ["todo:TODO.md"]);
        assert!(rules(&["src/main.rs"]).is_empty());
    }

    /// 本文の path は、差分が消した path を指すときだけ error。前からの欠落と --tracked は warning。
    #[test]
    fn path_references_fail_only_when_the_change_removed_the_target() {
        let files = [(
            "docs/a.md",
            "`docs/removed.md` と `docs/never.md`\n`docs/removed.md` は撤去した。\n",
        )];
        let labelled = |outcome: &Outcome| {
            let pick = |list: &[Finding]| -> Vec<String> {
                list.iter()
                    .filter_map(|finding| match finding {
                        Finding::Rule(rule) if rule.rule == Rule::PathReference => {
                            Some(rule.message.rsplit(' ').next().unwrap().to_owned())
                        }
                        _ => None,
                    })
                    .collect()
            };
            (pick(&outcome.findings), pick(&outcome.warnings))
        };
        // docs/removed.md を消した commit（a.md は触っていない）: 消した側の参照だけ error。
        let staged = evaluate(&input(&files, Some(&["docs/removed.md"])));
        // 撤去を説明する 2 行目は warning に留める。
        assert_eq!(
            labelled(&staged),
            (
                vec!["docs/removed.md".to_owned()],
                vec!["docs/removed.md".to_owned()]
            )
        );
        // a.md を書き換えた commit: 前からの欠落は warning。
        let touched = evaluate(&input(&files, Some(&["docs/a.md"])));
        assert_eq!(
            labelled(&touched),
            (
                Vec::new(),
                vec![
                    "docs/removed.md".to_owned(),
                    "docs/never.md".to_owned(),
                    "docs/removed.md".to_owned()
                ]
            )
        );
        assert_eq!(labelled(&evaluate(&input(&files, None))).1.len(), 3);
    }

    /// 写した参照文書の link は見ないが、写しを指す link は見る。
    #[test]
    fn copied_references_are_not_checked_in_their_repo() {
        let files = [
            (
                "docs/references/upstream/model.md",
                "[x](../../domain/x.md)\n",
            ),
            ("docs/README.md", "[m](references/upstream/gone.md)\n"),
        ];
        let mut site = input(&files, None);
        site.repo = Some("example/site".to_owned());
        assert_eq!(
            sources(&evaluate(&site)),
            ["docs/README.md:1: リンク先が tracked にありません -> references/upstream/gone.md"]
        );
        let mut other = input(&files, None);
        other.repo = Some("owner/other".to_owned());
        assert_eq!(sources(&evaluate(&other)).len(), 2);
    }
}
