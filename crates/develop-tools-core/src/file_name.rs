use crate::develop_tools_manifest::VERSIONED_MARKDOWN_DIRECTORIES;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    ffi::{OsStr, OsString},
    fs,
    path::{Component, Path, PathBuf},
    str,
};

const RULES: &str = include_str!("../../../config/file-name-rules.json");
const MANIFEST: &str = crate::develop_tools_manifest::PATH;
const FILE_NAMES: &str = "fileNames";
const EXCLUDED_DIRECTORIES: &str = "excludedDirectories";
const SKILLS_DIRECTORY: &str = ".claude/skills";
const DISTRIBUTED_SKILLS: &str = ".claude/skills/.distributed";
const DISTRIBUTION_LEDGER: &str = ".claude/sync-targets.json";
const DOCUMENT: &str = "docs/agents/develop-common-rules.md";
const BEGIN: &str = "<!-- BEGIN file-name-rules -->";
const END: &str = "<!-- END file-name-rules -->";
const USAGE: &str = "Usage: develop-tools file-name check (--staged|--tracked|--range BASE HEAD) [--new-names-only] [--report] [--json]
       develop-tools file-name docs (--render | --check [path])
Default: 現在の Git checkout を検査。docs --check の既定は docs/agents/develop-common-rules.md。
--staged と --tracked は Git index から設定を読みます。fileNames を変えたら、.config/develop-tools.json を stage してから実行してください。
--range は BASE と HEAD の差分を HEAD の設定で検査します。新規 ref の全桁ゼロの BASE は空の tree です。
--new-names-only は --staged または --range に追加でき、追加・改名先・複写先だけを検査します。親ディレクトリは比較元の木に存在しない名前が対象です。
Writes: なし。
Exit: 0 成功、1 違反または表のずれ、2 引数・設定・Git の異常。--report は命名違反で停止しません。";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Case {
    Kebab,
    Snake,
}

impl Case {
    fn label(self) -> &'static str {
        match self {
            Self::Kebab => "kebab-case",
            Self::Snake => "snake_case",
        }
    }

    fn accepts(self, name: &str, numeric_start: bool) -> bool {
        let separator = match self {
            Self::Kebab => '-',
            Self::Snake => '_',
        };
        let valid_start = name.as_bytes().first().is_some_and(|byte| {
            byte.is_ascii_lowercase() || (numeric_start && byte.is_ascii_digit())
        });
        valid_start
            && name.split(separator).all(|part| {
                !part.is_empty()
                    && part
                        .bytes()
                        .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
            })
    }
}

struct Rule<'a> {
    id: &'a str,
    target: &'a str,
    case: Case,
    pattern: &'a str,
    example: &'a str,
    extensions: Vec<&'a str>,
    fixed: Vec<&'a str>,
    suffixes: Vec<&'a str>,
    roots: Vec<&'a str>,
    localized: Vec<&'a str>,
    scoped_fixed: Vec<(&'a str, &'a str)>,
    leading_dot: bool,
}

fn text<'a>(value: &'a Value, key: &str) -> Result<&'a str, String> {
    value[key]
        .as_str()
        .ok_or_else(|| format!("命名規則の {key} が文字列ではありません"))
}

fn strings<'a>(value: &'a Value, key: &str) -> Result<Vec<&'a str>, String> {
    match value.get(key) {
        None => Ok(Vec::new()),
        Some(values) => values
            .as_array()
            .ok_or_else(|| format!("{key} が配列ではありません"))?
            .iter()
            .map(|item| {
                item.as_str()
                    .ok_or_else(|| format!("{key} に文字列以外があります"))
            })
            .collect(),
    }
}

fn rules(document: &Value) -> Result<Vec<Rule<'_>>, String> {
    document["rules"]
        .as_array()
        .ok_or("命名規則の rules が配列ではありません")?
        .iter()
        .map(|entry| {
            let case = match text(entry, "case")? {
                "kebab-case" => Case::Kebab,
                "snake_case" => Case::Snake,
                other => return Err(format!("未対応の命名ケースです: {other}")),
            };
            let pattern = text(entry, "pattern")?;
            if !matches!(
                pattern,
                "stem"
                    | "typescript"
                    | "markdown"
                    | "shell"
                    | "json"
                    | "rust-module-directory"
                    | "cargo-package-directory"
            ) {
                return Err(format!("未対応の命名パターンです: {pattern}"));
            }
            Ok(Rule {
                id: text(entry, "id")?,
                target: text(entry, "target")?,
                case,
                pattern,
                example: text(entry, "example")?,
                extensions: strings(entry, "extensions")?,
                fixed: strings(entry, "fixed")?,
                suffixes: strings(entry, "suffixes")?,
                roots: strings(entry, "roots")?,
                localized: strings(entry, "localized")?,
                scoped_fixed: entry.get("scopedFixed").map_or_else(
                    || Ok(Vec::new()),
                    |scoped| {
                        scoped
                            .as_array()
                            .ok_or("scopedFixed が配列ではありません")?
                            .iter()
                            .map(|item| Ok((text(item, "directory")?, text(item, "basename")?)))
                            .collect::<Result<_, String>>()
                    },
                )?,
                leading_dot: entry.get("leadingDot").map_or_else(
                    || Ok(false),
                    |option| option.as_bool().ok_or("leadingDot が真偽値ではありません"),
                )?,
            })
        })
        .collect()
}

fn ascii_digits(text: &str, len: usize) -> bool {
    text.len() == len && text.bytes().all(|byte| byte.is_ascii_digit())
}

fn localized_name(stem: &str, base: &str) -> bool {
    let Some(locale) = stem
        .strip_prefix(base)
        .and_then(|suffix| suffix.strip_prefix(['.', '-']))
    else {
        return false;
    };
    let (language, region) = locale.split_once('-').unwrap_or((locale, ""));
    let valid_language = language.len() == 2 && language.bytes().all(|b| b.is_ascii_lowercase());
    valid_language
        && (locale == language
            || (region.len() == 2 && region.bytes().all(|b| b.is_ascii_uppercase())))
}

impl Rule<'_> {
    fn accepts_file(
        &self,
        path: &Path,
        stem: &str,
        versioned_markdown_directories: &BTreeSet<PathBuf>,
    ) -> bool {
        let plain = |name| self.case.accepts(name, false);
        let parent = path.parent().unwrap_or_else(|| Path::new(""));
        if self.fixed.contains(&stem) {
            return true;
        }
        match self.pattern {
            "typescript" => {
                let base = stem.split('.').next().unwrap_or_default();
                plain(base.trim_prefix('_'))
            }
            "markdown" => {
                let pieces: Vec<_> = stem.splitn(4, '-').collect();
                let dated = matches!(pieces.as_slice(), [year, month, day, title]
                    if ascii_digits(year, 4) && ascii_digits(month, 2) && ascii_digits(day, 2)
                    && self.case.accepts(title, true));
                let adr = parent.iter().any(|part| part == "adr")
                    && stem.split_once('-').is_some_and(|(number, title)| {
                        ascii_digits(number, 4) && self.case.accepts(title, true)
                    });
                plain(stem)
                    || self.localized.iter().any(|base| localized_name(stem, base))
                    || dated
                    || adr
                    || accepts_versioned_markdown(path, stem, versioned_markdown_directories)
                    || self.scoped_fixed.iter().any(|(directory, basename)| {
                        stem == *basename && parent.iter().any(|part| part == *directory)
                    })
            }
            "shell" => {
                let mut base = stem.trim_prefix('_');
                let ordered = base
                    .split_once('-')
                    .filter(|(order, _)| ascii_digits(order, 2))
                    .filter(|_| self.roots.iter().any(|root| path.starts_with(root)));
                if let Some((_, name)) = ordered {
                    base = name;
                }
                if let Some((name, _)) = base
                    .rsplit_once('.')
                    .filter(|(_, suffix)| self.suffixes.contains(suffix))
                {
                    base = name;
                }
                self.case.accepts(base, ordered.is_some())
            }
            "json" => {
                plain(stem)
                    || (self.leading_dot && stem.strip_prefix('.').is_some_and(plain))
                    || stem.rsplit_once('.').is_some_and(|(base, suffix)| {
                        self.suffixes.contains(&suffix) && plain(base)
                    })
            }
            _ => plain(stem),
        }
    }
}

struct Repository {
    root: PathBuf,
    index_file: Option<PathBuf>,
    tree: Option<String>,
}

impl Repository {
    fn discover(cwd: &Path, mode: CheckMode) -> Result<Self, String> {
        let index_file = match mode {
            CheckMode::Staged | CheckMode::Tracked => env::var_os("GIT_INDEX_FILE"),
            CheckMode::Range { .. } => None,
        };
        let root = git_path(cwd, "--show-toplevel")?;
        let index_file = index_file
            .map(|index| validate_index_file(cwd, &root, Path::new(&index)))
            .transpose()?;
        let mut repo = Self {
            root,
            index_file,
            tree: None,
        };
        if let CheckMode::Range { head, .. } = mode {
            repo.tree = Some(repo.resolve_tree(head)?);
        }
        Ok(repo)
    }

    fn resolve_tree(&self, revision: &str) -> Result<String, String> {
        let revision = format!("{revision}^{{tree}}");
        let tree = self
            .git(&["rev-parse", "--verify", "--end-of-options", &revision])
            .map_err(|error| format!("{revision}: {error}"))?;
        String::from_utf8(tree)
            .map(|tree| tree.trim_end().to_owned())
            .map_err(|error| error.to_string())
    }

    fn staged_base(&self) -> Result<Option<String>, String> {
        let output = crate::git(&self.root)
            .args(["rev-parse", "--verify", "--quiet", "HEAD^{tree}"])
            .output()
            .map_err(|error| format!("git rev-parse HEAD: {error}"))?;
        match output.status.code() {
            Some(0) => String::from_utf8(output.stdout)
                .map(|tree| Some(tree.trim_end().to_owned()))
                .map_err(|error| error.to_string()),
            // An unborn HEAD has no comparison tree. The cached diff handles that case.
            Some(1) => Ok(None),
            _ => Err(format!(
                "git rev-parse HEAD: {}: {}",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            )),
        }
    }

    fn git(&self, args: &[impl AsRef<OsStr>]) -> Result<Vec<u8>, String> {
        let mut command = crate::git(&self.root);
        if let Some(index) = &self.index_file {
            command.env("GIT_INDEX_FILE", index);
        }
        git_output(command, args)
    }
}

fn git_output(
    mut command: std::process::Command,
    args: &[impl AsRef<OsStr>],
) -> Result<Vec<u8>, String> {
    let output = command
        .args(args)
        .output()
        .map_err(|error| error.to_string())?;
    if !output.status.success() {
        return Err(format!(
            "git {}: {}: {}",
            args[0].as_ref().to_string_lossy(),
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(output.stdout)
}

fn git_path(cwd: &Path, option: &str) -> Result<PathBuf, String> {
    let bytes = git_output(crate::git(cwd), &["rev-parse", option])?;
    let path = bytes.trim_suffix(b"\n");
    Ok(PathBuf::from(crate::portable::os_str_from_bytes(path)))
}

fn validate_index_file(cwd: &Path, root: &Path, index: &Path) -> Result<PathBuf, String> {
    let resolved = cwd.join(index).canonicalize().map_err(|error| {
        format!(
            "GIT_INDEX_FILE を読み取れません: {}: {error}",
            index.display()
        )
    })?;
    let git_dir = git_path(root, "--absolute-git-dir")?;
    let git_dir = git_dir.canonicalize().map_err(|error| {
        format!(
            "Git ディレクトリを確認できません: {}: {error}",
            git_dir.display()
        )
    })?;
    if !resolved.is_file() || !resolved.starts_with(git_dir) {
        return Err(format!(
            "GIT_INDEX_FILE は現在の worktree の Git ディレクトリ配下の通常ファイルを指定してください: {}",
            index.display()
        ));
    }
    Ok(resolved)
}

fn nul_paths(bytes: &[u8]) -> impl Iterator<Item = &[u8]> {
    bytes
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty())
}

fn inventory_paths(
    bytes: &[u8],
    regular_only: bool,
    from_tree: bool,
) -> Result<BTreeSet<&Path>, String> {
    nul_paths(bytes).try_fold(BTreeSet::new(), |mut paths, item| {
        let tab = item
            .iter()
            .position(|byte| *byte == b'\t')
            .ok_or("Git の追跡パスを読めません")?;
        let metadata = &item[..tab];
        let regular = metadata.starts_with(b"100644 ") || metadata.starts_with(b"100755 ");
        if (from_tree || metadata.ends_with(b" 0"))
            && if regular_only {
                regular
            } else {
                !metadata.starts_with(b"160000 ")
            }
        {
            paths.insert(Path::new(crate::portable::os_str_from_bytes(
                &item[tab + 1..],
            )));
        }
        Ok(paths)
    })
}

fn snapshot_blob(repo: &Repository, path: &Path) -> Result<Vec<u8>, String> {
    let mut name = OsString::from(repo.tree.as_deref().unwrap_or_default());
    name.push(":");
    name.push(path);
    repo.git(&[OsStr::new("show"), name.as_os_str()])
}

fn display_path(path: &Path) -> String {
    path.to_str().map_or_else(
        || {
            path.as_os_str()
                .as_encoded_bytes()
                .escape_ascii()
                .to_string()
        },
        str::to_owned,
    )
}

struct Settings {
    enabled: BTreeSet<String>,
    excluded_directories: BTreeSet<PathBuf>,
    versioned_markdown_directories: BTreeSet<PathBuf>,
}

fn settings(
    repo: &Repository,
    index: &BTreeSet<&Path>,
    rules: &[Rule<'_>],
    staged: bool,
) -> Result<Settings, String> {
    let manifest =
        crate::develop_tools_manifest::locate_in(|path| Ok(index.contains(Path::new(path))))?;
    let document = if let Some(manifest) = manifest {
        let bytes = snapshot_blob(repo, Path::new(manifest))?;
        serde_json::from_slice::<Value>(&bytes).map_err(|error| format!("{MANIFEST}: {error}"))?
    } else {
        Value::Null
    };
    let settings = &document[FILE_NAMES];
    if !settings.is_null() && !settings.is_object() {
        return Err(format!(
            "{MANIFEST} の fileNames がオブジェクトではありません"
        ));
    }
    let enabled = if settings.get("enabledRules").is_some() {
        strings(settings, "enabledRules")?
    } else {
        rules.iter().map(|rule| rule.id).collect()
    };
    for id in &enabled {
        if !rules.iter().any(|rule| rule.id == *id) {
            return Err(format!("未定義の命名規則です: {id}"));
        }
    }
    Ok(Settings {
        enabled: enabled.into_iter().map(str::to_owned).collect(),
        excluded_directories: declared_directories(
            repo,
            index,
            settings,
            EXCLUDED_DIRECTORIES,
            staged,
        )?,
        versioned_markdown_directories: declared_directories(
            repo,
            index,
            settings,
            VERSIONED_MARKDOWN_DIRECTORIES,
            staged,
        )?,
    })
}

fn declared_directories(
    repo: &Repository,
    index: &BTreeSet<&Path>,
    settings: &Value,
    key: &str,
    staged: bool,
) -> Result<BTreeSet<PathBuf>, String> {
    let invalid = |path: &Path| {
        format!(
            "{FILE_NAMES}.{key} は repo 相対のディレクトリで指定してください: {}",
            path.display()
        )
    };
    let directories = strings(settings, key)?
        .into_iter()
        .map(|name| {
            let path = Path::new(name);
            if name.split('/').any(|component| {
                component.is_empty()
                    || component == "."
                    || component == ".."
                    || component.contains(['*', '?', '[', ']', '\\', '\0'])
            }) || !path
                .components()
                .all(|part| matches!(part, Component::Normal(_)))
                || index.contains(path)
            {
                return Err(invalid(path));
            }
            Ok(path.to_owned())
        })
        .collect::<Result<BTreeSet<_>, _>>()?;
    if staged && !directories.is_empty() {
        // The staged inventory contains only manifests and configuration.
        let args: Vec<_> = ["ls-files", "--cached", "-z", "--"]
            .into_iter()
            .map(str::to_owned)
            .chain(
                directories
                    .iter()
                    .map(|path| format!(":(literal){}", path.display())),
            )
            .collect();
        let entries = repo.git(&args)?;
        if let Some(path) = nul_paths(&entries)
            .map(|path| Path::new(crate::portable::os_str_from_bytes(path)))
            .find(|path| directories.contains(*path))
        {
            return Err(invalid(path));
        }
    }
    Ok(directories)
}

fn accepts_versioned_markdown(path: &Path, stem: &str, directories: &BTreeSet<PathBuf>) -> bool {
    if path.extension() != Some(OsStr::new("md"))
        || !path
            .parent()
            .is_some_and(|parent| directories.contains(parent))
    {
        return false;
    }
    let mut parts = stem.split('.');
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
    matches!((parts.next(), parts.next(), parts.next(), parts.next()),
        (Some(major), Some(minor), Some(patch), None)
        if digits(major) && digits(minor) && digits(patch))
}

fn vendored_skill_directories(
    repo: &Repository,
    regular_index: &BTreeSet<&Path>,
) -> Result<Vec<PathBuf>, String> {
    let distributed = if regular_index.contains(Path::new(DISTRIBUTED_SKILLS)) {
        let bytes = snapshot_blob(repo, Path::new(DISTRIBUTED_SKILLS))?;
        let Ok(manifest) = String::from_utf8(bytes) else {
            return Ok(Vec::new());
        };
        Some(manifest)
    } else {
        if !regular_index.contains(Path::new(DISTRIBUTION_LEDGER)) {
            return Ok(Vec::new());
        }
        let ledger = snapshot_blob(repo, Path::new(DISTRIBUTION_LEDGER))?;
        // 配布元の台帳は、自分自身（metaRoot）を正本の置き場として宣言している。
        let is_source = serde_json::from_slice::<Value>(&ledger).is_ok_and(|ledger| {
            ledger["metaRoot"].as_str().is_some_and(|meta| {
                ledger["repositoryPolicies"][meta]["canonicalRoot"].as_str() == Some(meta)
            })
        });
        if !is_source {
            return Ok(Vec::new());
        }
        None
    };
    let selected = distributed
        .as_deref()
        .map(|manifest| manifest.lines().collect::<BTreeSet<_>>());

    let mut directories = Vec::new();
    for provenance in regular_index {
        let Ok(relative) = provenance.strip_prefix(SKILLS_DIRECTORY) else {
            continue;
        };
        let mut components = relative.components();
        let (Some(Component::Normal(name)), Some(Component::Normal(file)), None) =
            (components.next(), components.next(), components.next())
        else {
            continue;
        };
        let Some(name) = name.to_str() else {
            continue;
        };
        if file != "UPSTREAM.md" || selected.as_ref().is_some_and(|names| !names.contains(name)) {
            continue;
        }
        let directory = Path::new(SKILLS_DIRECTORY).join(name);
        if regular_index.contains(directory.join("SKILL.md").as_path())
            && is_upstream_provenance(&snapshot_blob(repo, provenance)?, name)
        {
            directories.push(directory);
        }
    }
    Ok(directories)
}

/// `UPSTREAM.md` が skill `name` の外部由来を示す記録か。
pub fn is_upstream_provenance(bytes: &[u8], name: &str) -> bool {
    let Ok(text) = std::str::from_utf8(bytes) else {
        return false;
    };
    let text = text.replace("\r\n", "\n");
    let Some((payload, _)) = text
        .strip_prefix("# Upstream provenance\n\n```json\n")
        .and_then(|text| text.split_once("\n```"))
    else {
        return false;
    };
    let Ok(record) = serde_json::from_str::<Value>(payload) else {
        return false;
    };
    let repository = record["repository"]
        .as_str()
        .and_then(|url| url.strip_prefix("https://"));
    let valid_repository = repository.is_some_and(|url| {
        url.split_once('/').is_some_and(|(host, path)| {
            !host.is_empty()
                && !path.trim_matches('/').is_empty()
                && !url.contains(char::is_whitespace)
        })
    });
    let valid_path = record["path"].as_str().is_some_and(|path| {
        path.split('/').all(|part| {
            !part.trim().is_empty() && !matches!(part, "." | "..") && !part.contains('\\')
        })
    });
    let full_commit = |key: &str| {
        record[key]
            .as_str()
            .is_some_and(|sha| sha.len() == 40 && sha.bytes().all(|byte| byte.is_ascii_hexdigit()))
    };
    record["name"] == name
        && valid_repository
        && valid_path
        && (full_commit("commit")
            || (record["commit"] == "未確認"
                && full_commit("importedCommit")
                && full_commit("verifiedUpstreamCommit")))
}

struct CheckResult {
    findings: BTreeMap<PathBuf, String>,
    excluded_directories: BTreeMap<PathBuf, usize>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CheckMode<'a> {
    Staged,
    Tracked,
    Range { base: &'a str, head: &'a str },
}

fn check(
    repo: &Repository,
    rules: &[Rule<'_>],
    mode: CheckMode,
    new_names_only: bool,
) -> Result<CheckResult, String> {
    let staged = mode == CheckMode::Staged;
    let inventory = if let Some(tree) = &repo.tree {
        repo.git(&["ls-tree", "-r", "-z", "--full-tree", tree])?
    } else if staged {
        repo.git(&[
            "ls-files",
            "--cached",
            "--stage",
            "-z",
            "--",
            "Cargo.toml",
            ":(glob)**/Cargo.toml",
            MANIFEST,
            crate::develop_tools_manifest::LEGACY_PATH,
            DISTRIBUTION_LEDGER,
            DISTRIBUTED_SKILLS,
            ":(glob).claude/skills/*/UPSTREAM.md",
            ":(glob).claude/skills/*/SKILL.md",
        ])?
    } else {
        repo.git(&["ls-files", "--cached", "--stage", "-z"])?
    };
    let from_tree = repo.tree.is_some();
    let index = inventory_paths(&inventory, false, from_tree)?;
    // With similarity detection off, adds include rename and copy destinations.
    // Existing names stay M or T regardless of repository diff settings.
    let new_names_filter = new_names_only.then_some("--diff-filter=A");
    let (changes, base_tree) = match mode {
        CheckMode::Staged => {
            let mut args = vec![
                "diff",
                "--cached",
                "--ignore-submodules=all",
                "--name-only",
                "-z",
                new_names_filter.unwrap_or("--diff-filter=ACMRT"),
            ];
            let base_tree = if new_names_only {
                args.push("--no-renames");
                repo.staged_base()?
            } else {
                None
            };
            if let Some(tree) = &base_tree {
                args.extend([tree.as_str(), "--"]);
            }
            (Some(repo.git(&args)?), base_tree)
        }
        CheckMode::Range { base, .. }
            if !matches!(base.len(), 40 | 64) || !base.bytes().all(|byte| byte == b'0') =>
        {
            let base = repo.resolve_tree(base)?;
            let head = repo.tree.as_deref().expect("range mode resolves HEAD");
            let changes = repo.git(&[
                "diff",
                "--no-ext-diff",
                "--no-renames",
                "--name-only",
                "-z",
                new_names_filter.unwrap_or("--diff-filter=ACMT"),
                &base,
                head,
                "--",
            ])?;
            (Some(changes), new_names_only.then_some(base))
        }
        CheckMode::Range { .. } | CheckMode::Tracked => (None, None),
    };
    let candidates = match &changes {
        Some(bytes) => nul_paths(bytes)
            .map(|path| Path::new(crate::portable::os_str_from_bytes(path)))
            .filter(|path| !from_tree || index.contains(path))
            .collect(),
        None => index.clone(),
    };
    let Settings {
        enabled,
        mut excluded_directories,
        versioned_markdown_directories,
    } = settings(repo, &index, rules, staged)?;
    if candidates
        .iter()
        .any(|path| path.starts_with(SKILLS_DIRECTORY))
    {
        let regular_index = inventory_paths(&inventory, true, from_tree)?;
        excluded_directories.extend(vendored_skill_directories(repo, &regular_index)?);
    }
    let rule = |id| {
        rules
            .iter()
            .find(|item| item.id == id && enabled.contains(item.id))
    };
    let module_rule = rule("rust-module-directory");
    let package_rule = rule("cargo-package-directory");
    let manifests: BTreeSet<_> = index
        .iter()
        .copied()
        .filter(|path| path.file_name().is_some_and(|name| name == "Cargo.toml"))
        .filter_map(Path::parent)
        .collect();
    let mut packages = BTreeSet::new();
    let mut findings = BTreeMap::new();
    let mut directory_findings = BTreeMap::new();
    let mut excluded_counts: BTreeMap<_, usize> = excluded_directories
        .iter()
        .map(|directory| (directory.as_path(), 0))
        .collect();
    for path in candidates {
        let mut excluded = None;
        for (directory, count) in &mut excluded_counts {
            if path != *directory && path.starts_with(directory) {
                *count += 1;
                // Ancestors sort before descendants. Only the outer boundary is visible.
                excluded.get_or_insert(*directory);
            }
        }
        let Some(filename) = path.file_name() else {
            continue;
        };
        let extension = path
            .extension()
            .and_then(OsStr::to_str)
            .unwrap_or_default()
            .to_ascii_lowercase();
        if excluded.is_none() {
            if let Some(rule) = rules.iter().find(|rule| {
                rule.extensions.contains(&extension.as_str())
                    && enabled.contains(rule.id)
                    && path.file_stem().and_then(OsStr::to_str).is_none_or(|stem| {
                        !rule.accepts_file(path, stem, &versioned_markdown_directories)
                    })
            }) {
                findings.insert(path.to_owned(), rule.id.to_owned());
            }
            if let Some(parent) = path.parent().filter(|_| filename == "Cargo.toml") {
                packages.insert(parent);
            }
        }
        if extension != "rs" {
            continue;
        }
        let path = excluded.unwrap_or(path);
        let boundary = path
            .ancestors()
            .skip(1)
            .find(|dir| manifests.contains(dir))
            .unwrap_or_else(|| Path::new(""));
        if manifests.contains(boundary) {
            packages.insert(boundary);
        }
        if let Some(rule) = module_rule {
            let mut relative = PathBuf::from(boundary);
            let mut found_root = false;
            for component in path
                .strip_prefix(boundary)
                .expect("ancestor")
                .parent()
                .expect("file parent")
                .iter()
            {
                relative.push(component);
                let part = component.to_str();
                if found_root && part.is_none_or(|part| !rule.case.accepts(part, false)) {
                    directory_findings.insert(relative.clone(), rule.id.to_owned());
                }
                found_root |= part.is_some_and(|part| rule.roots.contains(&part));
            }
        }
    }
    if let Some(rule) = package_rule {
        for dir in packages {
            let Some(label) = dir.file_name() else {
                continue;
            };
            if label
                .to_str()
                .is_some_and(|label| rule.case.accepts(label, false))
                || !manifests.contains(dir)
            {
                continue;
            }
            let manifest = dir.join("Cargo.toml");
            let blob = snapshot_blob(repo, &manifest)?;
            let manifest: toml::Table = str::from_utf8(&blob)
                .map_err(|error| error.to_string())?
                .parse()
                .map_err(|error| format!("{}: {error}", manifest.display()))?;
            if manifest.get("package").is_some_and(toml::Value::is_table) {
                directory_findings.insert(dir.to_owned(), rule.id.to_owned());
            }
        }
    }
    if let Some(base_tree) = base_tree.filter(|_| !directory_findings.is_empty()) {
        let inventory = repo.git(&["ls-tree", "-r", "-d", "-z", "--full-tree", &base_tree])?;
        let existing_directories = inventory_paths(&inventory, false, true)?;
        directory_findings.retain(|path, _| !existing_directories.contains(path.as_path()));
    }
    findings.extend(directory_findings);
    Ok(CheckResult {
        findings,
        excluded_directories: excluded_counts
            .into_iter()
            .map(|(path, count)| (path.to_owned(), count))
            .collect(),
    })
}

fn render(rules: &[Rule<'_>], document: &Value) -> String {
    let mut block = format!("{BEGIN}\n\n| 対象 | 規則 | 例 |\n| --- | --- | --- |\n");
    for rule in rules {
        let mut notes = Vec::new();
        match rule.pattern {
            "typescript" => notes.push("基底名のみ、補助の先頭 _ 可".to_owned()),
            "markdown" => notes.push("慣習名、日付付き記録、番号付き ADR".to_owned()),
            "shell" => notes
                .push("補助の先頭 _ 可、番号付き起動順は repo 直下の指定ディレクトリ内".to_owned()),
            _ => {}
        }
        if !rule.roots.is_empty() {
            notes.push(format!("対象ディレクトリ {}", rule.roots.join("・")));
        }
        if !rule.fixed.is_empty() {
            notes.push(format!("固定名 {}", rule.fixed.join("・")));
        }
        if !rule.localized.is_empty() {
            notes.push(format!("言語タグ付き {}", rule.localized.join("・")));
        }
        for (directory, basename) in &rule.scoped_fixed {
            notes.push(format!("{directory}/ 配下の {basename}"));
        }
        if rule.leading_dot {
            notes.push("先頭のドット＋kebab-case の隠し設定名".to_owned());
        }
        if !rule.suffixes.is_empty() {
            notes.push(format!("役割接尾辞 .{}", rule.suffixes.join("・.")));
        }
        let supplement = if notes.is_empty() {
            String::new()
        } else {
            format!("（{}）", notes.join("、"))
        };
        block.push_str(&format!(
            "| {} | {}{} | {} |\n",
            rule.target,
            rule.case.label(),
            supplement,
            rule.example
        ));
    }
    block.push_str(&format!(
        "| 全拡張子の共通除外 | 生成物・外部取り込み物のディレクトリを除外。ファイル単位の指定は不可 | `{MANIFEST}` の `{FILE_NAMES}.{EXCLUDED_DIRECTORIES}` |\n"
    ));
    block.push_str(&format!(
        "\n{}\n\n{END}\n",
        document["pending"].as_str().unwrap_or_default()
    ));
    block
}

fn check_document(path: &Path, expected: &str) -> Result<bool, String> {
    let actual =
        fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let mut blocks = actual.match_indices(BEGIN);
    let Some((start, _)) = blocks.next() else {
        return Ok(false);
    };
    Ok(blocks.next().is_none()
        && actual.matches(END).count() == 1
        && actual[start..].starts_with(expected))
}

pub fn run(args: &[String]) -> Result<u8, String> {
    let help = |arg: &str| matches!(arg, "--help" | "-h");
    if matches!(args, [arg] if help(arg))
        || matches!(args, [command, arg] if matches!(command.as_str(), "check" | "docs") && help(arg))
    {
        println!("{USAGE}");
        return Ok(0);
    }
    let document: Value = serde_json::from_str(RULES).map_err(|error| error.to_string())?;
    let rules = rules(&document)?;
    match args {
        [command, flag] if command == "docs" && flag == "--render" => {
            print!("{}", render(&rules, &document));
            Ok(0)
        }
        [command, flag, rest @ ..] if command == "docs" && flag == "--check" && rest.len() <= 1 => {
            let path = Path::new(rest.first().map(String::as_str).unwrap_or(DOCUMENT));
            if check_document(path, &render(&rules, &document))? {
                return Ok(0);
            }
            eprintln!(
                "{} の命名規則表が正本と一致しません。develop-tools file-name docs --render で再生成してください。",
                path.display()
            );
            Ok(1)
        }
        [command, args @ ..] if command == "check" => {
            let (mode, options) = match args {
                [flag, options @ ..] if flag == "--staged" => (CheckMode::Staged, options),
                [flag, options @ ..] if flag == "--tracked" => (CheckMode::Tracked, options),
                [flag, base, head, options @ ..] if flag == "--range" => {
                    (CheckMode::Range { base, head }, options)
                }
                _ => return Err(USAGE.to_owned()),
            };
            let new_names_only = options.iter().any(|opt| opt == "--new-names-only");
            if options
                .iter()
                .any(|opt| !matches!(opt.as_str(), "--report" | "--json" | "--new-names-only"))
                || options.iter().collect::<BTreeSet<_>>().len() != options.len()
                || (mode == CheckMode::Tracked && new_names_only)
            {
                return Err(USAGE.to_owned());
            }
            let cwd = env::current_dir().map_err(|error| error.to_string())?;
            let repo = Repository::discover(&cwd, mode)?;
            let CheckResult {
                findings,
                excluded_directories,
            } = check(&repo, &rules, mode, new_names_only)?;
            if options.iter().any(|option| option == "--json") {
                let rows: Vec<_> = findings
                    .iter()
                    .map(|(path, id)| json!({"path": display_path(path), "rule": id}))
                    .collect();
                let excluded: BTreeMap<_, _> = excluded_directories
                    .iter()
                    .map(|(path, count)| (display_path(path), count))
                    .collect();
                println!(
                    "{}",
                    json!({"count": rows.len(), "violations": rows, "excludedDirectories": excluded})
                );
            } else {
                for (path, id) in &findings {
                    println!("{:?}: {id}", display_path(path));
                }
                println!("違反 {} 件", findings.len());
            }
            Ok(u8::from(
                !findings.is_empty() && !options.iter().any(|option| option == "--report"),
            ))
        }
        _ => Err(USAGE.to_owned()),
    }
}
