//! The repository-local tool pin has one schema and two distribution forms.
use std::collections::BTreeSet;
use std::path::Path;

use serde_json::{Value, json};

/// 版固定 file の置き場。旧い [`LEGACY_PATH`] が残っていれば止める。
pub const PATH: &str = ".config/develop-tools.json";
/// 退役した置き場。現在の作業木では拒否し、過去 tag の commit の読取だけで許可する。
pub const LEGACY_PATH: &str = ".develop-tools.json";
/// 新旧の両方があるときの失敗の先頭の語。
pub const DUPLICATED: &str = "manifest_duplicated";
pub const RESOLVER_PATH: &str = ".develop-tools/resolve";
pub const CONFIG_RESOLVER_PATH: &str = ".config/develop-tools/resolve";
pub const LINUX_TARGET: &str = "x86_64-unknown-linux-gnu";
pub const MACOS_TARGET: &str = "aarch64-apple-darwin";
pub const VERSIONED_MARKDOWN_DIRECTORIES: &str = "versionedMarkdownDirectories";
/// ADR 番号の契約の欄。値の正本は配る側の台帳で、配布がこの名前のまま写す。
/// 作業ツリーの `root` で版固定 file を探し、repo 相対の path を返す。無ければ `None`。
pub fn locate(root: &Path) -> Result<Option<&'static str>, String> {
    locate_in(|path| match std::fs::symlink_metadata(root.join(path)) {
        Ok(_) => Ok(true),
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) =>
        {
            Ok(false)
        }
        Err(error) => Err(format!("{}: {error}", root.join(path).display())),
    })
}

/// index や commit の tree など、1 つの参照元の中で版固定 file を探す。
/// `exists` は repo 相対の path がその参照元にあるかを答える。
pub fn locate_in(
    exists: impl FnMut(&str) -> Result<bool, String>,
) -> Result<Option<&'static str>, String> {
    locate_with_legacy(exists, false)
}

/// 過去 tag の読み元内で宣言を探す。旧配置だけなら読み、新旧両方は拒否する。
pub fn locate_tag_in(
    exists: impl FnMut(&str) -> Result<bool, String>,
) -> Result<Option<&'static str>, String> {
    locate_with_legacy(exists, true)
}

fn locate_with_legacy(
    mut exists: impl FnMut(&str) -> Result<bool, String>,
    allow_legacy: bool,
) -> Result<Option<&'static str>, String> {
    match (exists(PATH)?, exists(LEGACY_PATH)?) {
        (true, true) => Err(format!(
            "{DUPLICATED}: {PATH} と {LEGACY_PATH} の両方があります（{PATH} の 1 つにしてください）"
        )),
        (true, false) => Ok(Some(PATH)),
        (false, true) if allow_legacy => Ok(Some(LEGACY_PATH)),
        (false, true) => Err(format!(
            "manifest_legacy: {LEGACY_PATH} は旧い置き場です（{PATH} へ移してください）"
        )),
        (false, false) => Ok(None),
    }
}

pub const ADR_CONTRACT_KEYS: [&str; 3] = [
    "adrMigratedThrough",
    "adrReservedNumbers",
    "adrSanitizedNumbers",
];

pub enum Pin<'a> {
    Legacy {
        version: &'a str,
        linux: &'a str,
    },
    Resolver {
        version: &'a str,
        linux: &'a str,
        macos: &'a str,
    },
    KeepResolver,
    /// 道具を配る側の repo。版の固定を持たない宣言のまま書き換える。
    Unpinned,
}

/// 設定で使う OS 名。GitHub の `runner.os` や Release asset の target triple とは混ぜない。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    Linux,
    Macos,
    Windows,
}

impl Platform {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Linux => "linux",
            Self::Macos => "macos",
            Self::Windows => "windows",
        }
    }

    fn parse(name: &str) -> Option<Self> {
        [Self::Linux, Self::Macos, Self::Windows]
            .into_iter()
            .find(|platform| platform.as_str() == name)
    }
}

/// Release の macOS 検査を担当する入口。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MacosPreflight {
    Github,
    Mini,
    MiniOnly,
}

impl MacosPreflight {
    pub fn uses_mini(self) -> bool {
        matches!(self, Self::Mini | Self::MiniOnly)
    }
}

/// staged の ADR 検査が照合する番号の契約。欄の無い配列は空として読む。
#[derive(Debug, Default, PartialEq, Eq)]
pub struct AdrContract {
    pub migrated_through: Option<u32>,
    pub reserved_numbers: Vec<u32>,
    pub sanitized_numbers: Vec<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlatformCheck {
    #[serde(alias = "generic_cpu")]
    pub generic_cpu: bool,
    /// 1 つの path か重複の無い空でない配列で宣言し、読んだ後は常に配列。
    #[serde(alias = "cargo_workspaces")]
    pub cargo_workspaces: Vec<String>,
    pub bun: bool,
    pub setup: Option<String>,
    /// `--run-ignored only` で続けて回す ignored test の nextest の filterset。
    #[serde(alias = "run_ignored")]
    pub run_ignored: Option<String>,
    /// Repo root で起動する検査入口。先頭は実行ファイルで、残りはそのまま引数に渡す。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<Vec<String>>,
}

/// 軽い CI（`ci-develop.yml` の標準の区画）の宣言。repo の中身の事実なので repo が書き、
/// develop-sync は読むだけで書き換えない。
#[derive(Debug, PartialEq, Eq)]
pub struct CiDeclaration {
    pub generic_cpu: bool,
    pub record_only_skip: bool,
    /// Skip docs-only pushes; the repository must check docs locally before shipping.
    pub skip_docs_only_push: bool,
    pub file_name_check: FileNameCheck,
    pub rust: Option<RustCi>,
    pub bun: Option<BunCi>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct RustCi {
    pub workspaces: Vec<String>,
    pub test_runner: String,
    pub cache_toolchain: bool,
    pub runner_disk_headroom: bool,
    pub fetch_history: bool,
    /// 区画の Rust job の最後に `run:` へそのまま置く 1 行の command。
    pub extra_steps: Vec<String>,
    /// 省略時は従来の単一 job。
    pub jobs: Option<Vec<RustCiJob>>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct RustCiJob {
    pub name: String,
    pub checks: Vec<RustCheck>,
    pub extra_steps: Vec<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum RustCheck {
    Fmt,
    Clippy,
    Test,
}

impl RustCheck {
    pub const ALL: [Self; 3] = [Self::Fmt, Self::Clippy, Self::Test];

    const fn name(self) -> &'static str {
        match self {
            Self::Fmt => "fmt",
            Self::Clippy => "clippy",
            Self::Test => "test",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OxcMode {
    #[default]
    Off,
    Compare,
    Required,
}

#[derive(Debug, PartialEq, Eq)]
pub enum OxcCompareMode {
    ExistingEntrypoint { step: String },
    ManagedStep,
}

#[derive(Debug, PartialEq, Eq)]
pub struct OxcComparePlacement {
    pub workflow: String,
    pub job: String,
    pub mode: OxcCompareMode,
}

#[derive(Debug, PartialEq, Eq)]
pub struct BunCi {
    pub dirs: Vec<String>,
    /// install を repo の `ci:install` script に任せる（`true` のとき）。既定は素の `bun install`。
    pub ci_install: bool,
    pub tsrs_compare: bool,
    pub oxc: OxcMode,
    pub oxc_compare_placement: Option<OxcComparePlacement>,
    pub test: Option<BunTest>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct BunTest {
    pub command: String,
    pub shards: u64,
    pub prepare_uses: Option<String>,
    pub build: Option<String>,
}

/// `release.notes` の宣言。無ければ `release` は今の本文の作り方と軽量 tag を保つ。
#[derive(Debug, PartialEq, Eq)]
pub struct ReleaseNotes {
    pub mode: NotesMode,
    pub language: NotesLanguage,
}

#[derive(Debug, PartialEq, Eq)]
pub enum NotesMode {
    /// CHANGELOG からの抽出だけで本文を作る。
    Changelog(NotesSource),
    /// 推論で本文を作り、使えないときは `fallback` の抽出に戻す。
    Ai {
        fallback: NotesSource,
        audience: NotesAudience,
    },
}

/// CHANGELOG から本文を抽出する方法。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotesSource {
    /// 月別の追記の抽出。
    ChangelogAdditions,
    /// 版の節の抽出。
    ChangelogSection,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NotesLanguage {
    #[default]
    Ja,
    En,
}

/// 公開範囲。`gh` で visibility を引かず、宣言で持つ。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotesAudience {
    Private,
    Public,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ChangelogFormat {
    #[default]
    Monthly,
    KeepAChangelog,
}

/// repo が版固定 file（[`PATH`]）で宣言する値。版の固定（`version`・`sha256`）は
/// [`known_shape`] が見るので、ここでは読まない。道具を配る側の repo の形でも読める。
#[derive(Debug)]
pub struct Declaration {
    /// 省略時だけ旧規則を使う、検証済みの Release tag prefix。
    pub tag_prefix: crate::release_tag::TagPrefix,
    /// 文書検査の組の名前。定義と名前の解決は island-docs が持つ。
    pub docs_profile: Option<String>,
    /// `python.allowed` の path。file か、配下すべてを許す directory。
    pub python_allowed: Vec<String>,
    pub integration_branch: Option<String>,
    /// 宣言が無ければ空。既定の OS を補わない。
    pub platforms: Vec<Platform>,
    pub platform_check: PlatformCheck,
    pub preflight_workflow: Option<String>,
    pub macos_preflight: MacosPreflight,
    pub release: Option<Value>,
    pub changelog_stamp: bool,
    pub changelog_from_git_log: bool,
    pub changelog_format: ChangelogFormat,
    /// `release.notes` が無ければ `None`。
    pub release_notes: Option<ReleaseNotes>,
    /// 契約の欄が 1 つも無ければ `None`。
    pub adr_contract: Option<AdrContract>,
    /// `ci` の欄が無ければ `None`。
    pub ci: Option<CiDeclaration>,
}

impl Declaration {
    /// CHANGELOG と Release 本文は同じ言語宣言を使う。未宣言は日本語。
    pub fn changelog_language(&self) -> NotesLanguage {
        self.release_notes
            .as_ref()
            .map_or(NotesLanguage::Ja, |notes| notes.language)
    }
}

fn optional_string(
    object: &serde_json::Map<String, Value>,
    key: &str,
) -> Result<Option<String>, String> {
    match object.get(key) {
        None => Ok(None),
        Some(Value::String(text)) if !text.is_empty() => Ok(Some(text.clone())),
        Some(_) => Err(format!("不正な {key}")),
    }
}

fn adr_number(value: &Value, key: &str) -> Result<u32, String> {
    value
        .as_u64()
        .and_then(|number| u32::try_from(number).ok())
        .ok_or_else(|| format!("不正な {key}"))
}

fn adr_numbers(object: &serde_json::Map<String, Value>, key: &str) -> Result<Vec<u32>, String> {
    match object.get(key) {
        None => Ok(Vec::new()),
        Some(Value::Array(items)) => items.iter().map(|item| adr_number(item, key)).collect(),
        Some(_) => Err(format!("不正な {key}")),
    }
}

/// `value` の object から ADR 番号の契約を読む。欄が 1 つも無ければ `None`。
pub fn adr_contract(value: &Value) -> Result<Option<AdrContract>, String> {
    let object = value.as_object().ok_or("JSON object が必要です")?;
    if !ADR_CONTRACT_KEYS
        .iter()
        .any(|key| object.contains_key(*key))
    {
        return Ok(None);
    }
    let [migrated, reserved, sanitized] = ADR_CONTRACT_KEYS;
    Ok(Some(AdrContract {
        migrated_through: object
            .get(migrated)
            .map(|value| adr_number(value, migrated))
            .transpose()?,
        reserved_numbers: adr_numbers(object, reserved)?,
        sanitized_numbers: adr_numbers(object, sanitized)?,
    }))
}

/// repo 直下からの相対 path を `/` 区切りで書く。共通 workflow の plan も同じ規則で読むので、
/// OS で意味が変わる `\` と `:`（Windows の drive）、外へ出る `..`、書き方の揺れ（`./`・`//`・末尾の `/`）を受けない。
/// 改行などの制御文字は、workflow の YAML の引用の中で空白へ折り畳まれて別の path になるので受けない。
fn relative_workspace(path: &str) -> bool {
    path == "."
        || (!path.contains(['\\', ':'])
            && !path.chars().any(char::is_control)
            && path
                .split('/')
                .all(|segment| !matches!(segment, "" | "." | "..")))
}

fn generic_cargo_cpu(check: Option<&Value>) -> Result<bool, String> {
    match check.and_then(|check| check.get("cpu")) {
        None => Ok(false),
        Some(value) if value.as_str() == Some("generic") => Ok(true),
        Some(_) => Err("platformCheck.cpu は generic だけを指定できます".into()),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileNameCheck {
    Off,
    Tracked,
    Changed,
}

pub fn file_name_check(ci: &Value) -> Result<FileNameCheck, String> {
    match ci.get("fileNameCheck") {
        None | Some(Value::Bool(false)) => Ok(FileNameCheck::Off),
        Some(Value::Bool(true)) => Ok(FileNameCheck::Tracked),
        Some(Value::String(value)) if value == "changed" => Ok(FileNameCheck::Changed),
        _ => Err("ci.fileNameCheck は true、false、または changed を指定してください".into()),
    }
}

/// `value` の object から軽い CI の宣言を読む。欄が無ければ `None`。
pub fn ci_declaration(value: &Value) -> Result<Option<CiDeclaration>, String> {
    let object = value.as_object().ok_or("JSON object が必要です")?;
    let Some(ci) = object.get("ci") else {
        return Ok(None);
    };
    let ci = stack(
        ci,
        "ci",
        &[
            "rust",
            "bun",
            "recordOnlySkip",
            "skipDocsOnlyPush",
            "fileNameCheck",
        ],
    )?;
    if !ci.contains_key("rust") && !ci.contains_key("bun") {
        return Err("ci は rust か bun の片方か両方を持たなければなりません".into());
    }
    let rust = match ci.get("rust") {
        None => None,
        Some(rust) => {
            let rust = stack(
                rust,
                "ci.rust",
                &[
                    "workspaces",
                    "extraSteps",
                    "testRunner",
                    "cacheToolchain",
                    "runnerDiskHeadroom",
                    "fetchHistory",
                    "jobs",
                ],
            )?;
            let test_runner = match rust.get("testRunner") {
                None => "cargo",
                Some(Value::String(value)) if matches!(value.as_str(), "cargo" | "nextest") => {
                    value.as_str()
                }
                Some(_) => return Err("ci.rust.testRunner は cargo または nextest にする".into()),
            };
            let cache_toolchain = match rust.get("cacheToolchain") {
                None => false,
                Some(Value::Bool(value)) => *value,
                Some(_) => return Err("ci.rust.cacheToolchain は真偽値でなければなりません".into()),
            };
            let runner_disk_headroom = match rust.get("runnerDiskHeadroom") {
                None => false,
                Some(Value::Bool(value)) => *value,
                Some(_) => {
                    return Err("ci.rust.runnerDiskHeadroom は真偽値でなければなりません".into());
                }
            };
            let fetch_history = match rust.get("fetchHistory") {
                None => false,
                Some(Value::Bool(value)) => *value,
                Some(_) => return Err("ci.rust.fetchHistory は真偽値でなければなりません".into()),
            };
            let extra_steps = extra_steps(rust)?;
            let jobs = rust
                .get("jobs")
                .map(|value| rust_jobs(value, extra_steps.len()))
                .transpose()?;
            Some(RustCi {
                workspaces: directories(rust, "ci.rust", "workspaces")?,
                test_runner: test_runner.to_owned(),
                cache_toolchain,
                runner_disk_headroom,
                fetch_history,
                extra_steps,
                jobs,
            })
        }
    };
    let bun = match ci.get("bun") {
        None => None,
        Some(bun) => {
            let bun = stack(
                bun,
                "ci.bun",
                &[
                    "dirs",
                    "ciInstall",
                    "test",
                    "tsrsCompare",
                    "oxc",
                    "oxcComparePlacement",
                ],
            )?;
            let ci_install = match bun.get("ciInstall") {
                None => false,
                Some(Value::Bool(flag)) => *flag,
                Some(_) => return Err("ci.bun.ciInstall は真偽値でなければなりません".into()),
            };
            let tsrs_compare = match bun.get("tsrsCompare") {
                None => false,
                Some(Value::Bool(flag)) => *flag,
                Some(_) => return Err("ci.bun.tsrsCompare は真偽値でなければなりません".into()),
            };
            let oxc = match bun.get("oxc") {
                None => OxcMode::Off,
                Some(Value::String(mode)) => match mode.as_str() {
                    "off" => OxcMode::Off,
                    "compare" => OxcMode::Compare,
                    "required" => OxcMode::Required,
                    _ => return Err("ci.bun.oxc は off、compare、required のいずれかです".into()),
                },
                _ => return Err("ci.bun.oxc は off、compare、required のいずれかです".into()),
            };
            let dirs = directories(bun, "ci.bun", "dirs")?;
            if oxc == OxcMode::Required && dirs.iter().any(|dir| dir.contains(['{', '}'])) {
                return Err("ci.bun.dirs に hook の展開と衝突する括弧があります".into());
            }
            Some(BunCi {
                dirs,
                ci_install,
                tsrs_compare,
                oxc,
                oxc_compare_placement: bun
                    .get("oxcComparePlacement")
                    .map(|value| {
                        if oxc == OxcMode::Required {
                            return Err(
                                "ci.bun.oxcComparePlacement は compare または off 専用です".into(),
                            );
                        }
                        oxc_compare_placement(value)
                    })
                    .transpose()?,
                test: bun.get("test").map(bun_test).transpose()?,
            })
        }
    };
    let flag = |name: &str| match ci.get(name) {
        None => Ok(false),
        Some(Value::Bool(value)) => Ok(*value),
        Some(_) => Err(format!("ci.{name} は真偽値でなければなりません")),
    };
    let record_only_skip = flag("recordOnlySkip")?;
    let skip_docs_only_push = flag("skipDocsOnlyPush")?;
    let file_name_check = file_name_check(&value["ci"])?;
    if record_only_skip && rust.as_ref().is_some_and(|rust| rust.jobs.is_some()) {
        return Err("ci.rust.jobs と ci.recordOnlySkip は併用できません".into());
    }
    if record_only_skip && skip_docs_only_push {
        return Err("ci.skipDocsOnlyPush と ci.recordOnlySkip は同時にtrueにできません".into());
    }
    if file_name_check != FileNameCheck::Off && skip_docs_only_push {
        return Err("ci.fileNameCheck は ci.skipDocsOnlyPush と併用できません".into());
    }
    if file_name_check != FileNameCheck::Off
        && bun
            .as_ref()
            .is_some_and(|bun| bun.oxc_compare_placement.is_some())
    {
        return Err("ci.fileNameCheck は ci.bun.oxcComparePlacement と併用できません".into());
    }
    Ok(Some(CiDeclaration {
        generic_cpu: generic_cargo_cpu(object.get("platformCheck"))?,
        record_only_skip,
        skip_docs_only_push,
        file_name_check,
        rust,
        bun,
    }))
}

fn rust_jobs(value: &Value, extra_step_count: usize) -> Result<Vec<RustCiJob>, String> {
    let jobs = value
        .as_array()
        .filter(|jobs| jobs.len() >= 2)
        .ok_or("ci.rust.jobs は 2 要素以上の配列でなければなりません")?;
    let mut names = BTreeSet::new();
    let mut checks_seen = BTreeSet::new();
    let mut extra_steps_seen = BTreeSet::new();
    let mut result = Vec::with_capacity(jobs.len());
    for (index, entry) in jobs.iter().enumerate() {
        let path = format!("ci.rust.jobs[{index}]");
        let job = stack(entry, &path, &["name", "checks", "extraSteps"])?;
        let raw_name = job.get("name").unwrap_or(&Value::Null);
        let name = raw_name
            .as_str()
            .filter(|name| {
                let alphanumeric = |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit();
                name.bytes().next().is_some_and(alphanumeric)
                    && name.bytes().all(|byte| alphanumeric(byte) || byte == b'-')
            })
            .ok_or_else(|| format!("{path}.name が不正です: {raw_name}"))?;
        if !names.insert(name) {
            return Err(format!("{path}.name {name} が重複しています"));
        }
        let array = |key| match job.get(key) {
            None => Ok(&[][..]),
            Some(value) => value
                .as_array()
                .map(Vec::as_slice)
                .ok_or_else(|| format!("{path}.{key} は配列でなければなりません")),
        };
        let mut checks = Vec::new();
        for value in array("checks")? {
            let check = RustCheck::ALL
                .into_iter()
                .find(|check| value.as_str() == Some(check.name()))
                .ok_or_else(|| format!("{path}.checks の検査名が不明です: {value}"))?;
            if !checks_seen.insert(check) {
                return Err(format!(
                    "{path}.checks の {} が重複しています",
                    check.name()
                ));
            }
            checks.push(check);
        }
        let mut extra_steps = Vec::new();
        for value in array("extraSteps")? {
            let number = value
                .as_u64()
                .ok_or_else(|| format!("{path}.extraSteps は 0 以上の整数にする: {value}"))?;
            let step = usize::try_from(number)
                .ok()
                .filter(|step| *step < extra_step_count)
                .ok_or_else(|| format!("{path}.extraSteps[{number}] は範囲外です"))?;
            if !extra_steps_seen.insert(step) {
                return Err(format!("{path}.extraSteps[{step}] が重複しています"));
            }
            extra_steps.push(step);
        }
        if checks.is_empty() && extra_steps.is_empty() {
            return Err(format!("{path} の割り当てが空です"));
        }
        result.push(RustCiJob {
            name: name.to_owned(),
            checks,
            extra_steps,
        });
    }
    for check in RustCheck::ALL {
        if !checks_seen.contains(&check) {
            return Err(format!("ci.rust.jobs: {} が未割り当てです", check.name()));
        }
    }
    if let Some(step) = (0..extra_step_count).find(|step| !extra_steps_seen.contains(step)) {
        return Err(format!("ci.rust.jobs: extraSteps[{step}] が未割り当てです"));
    }
    Ok(result)
}

fn bun_test(value: &Value) -> Result<BunTest, String> {
    let test = stack(
        value,
        "ci.bun.test",
        &["command", "shards", "prepareUses", "build"],
    )?;
    let command = |key: &str| -> Result<String, String> {
        test.get(key)
            .and_then(Value::as_str)
            .filter(|value| !value.trim().is_empty() && single_line_command(value))
            .map(str::to_owned)
            .ok_or_else(|| {
                format!("ci.bun.test.{key} は式と改行を含まない空でない1行のcommandにする")
            })
    };
    let shards = test
        .get("shards")
        .and_then(Value::as_u64)
        .filter(|n| *n >= 1)
        .ok_or("ci.bun.test.shards は1以上の整数にする")?;
    let prepare_uses = test
        .get("prepareUses")
        .map(|value| {
            value
                .as_str()
                .filter(|path| {
                    path.strip_prefix("./").is_some_and(|relative| {
                        relative != "." && relative_workspace(relative) && !relative.contains("${{")
                    })
                })
                .map(str::to_owned)
                .ok_or("ci.bun.test.prepareUses は ./ で始まるrepo内local actionのpathにする")
        })
        .transpose()?;
    Ok(BunTest {
        command: command("command")?,
        shards,
        prepare_uses,
        build: test.get("build").map(|_| command("build")).transpose()?,
    })
}

/// 宣言の object を読み、`keys` の外の欄を名前付きで拒む。
fn stack<'a>(
    value: &'a Value,
    name: &str,
    keys: &[&str],
) -> Result<&'a serde_json::Map<String, Value>, String> {
    let object = value
        .as_object()
        .ok_or_else(|| format!("{name} は object でなければなりません"))?;
    match object.keys().find(|key| !keys.contains(&key.as_str())) {
        Some(key) => Err(format!("{name}.{key} は未知の欄です")),
        None => Ok(object),
    }
}

fn oxc_compare_placement(value: &Value) -> Result<OxcComparePlacement, String> {
    const FIELD: &str = "ci.bun.oxcComparePlacement";
    let object = stack(value, FIELD, &["mode", "workflow", "job", "step"])?;
    let text = |key| {
        object
            .get(key)
            .and_then(Value::as_str)
            .filter(|value| !value.trim().is_empty() && !value.chars().any(char::is_control))
            .ok_or_else(|| format!("{FIELD}.{key} は空でない1行の文字列にしてください"))
    };
    let workflow = text("workflow")?;
    let workflow = workflow.trim_prefix(".github/workflows/");
    let (stem, extension) = workflow.rsplit_once('.').unwrap_or_default();
    if stem.is_empty()
        || stem.starts_with('.')
        || !matches!(extension, "yml" | "yaml")
        || !stem
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
    {
        return Err(format!(
            "{FIELD}.workflow は .github/workflows 直下の YAML を指定してください"
        ));
    }
    let job = text("job")?;
    if !job
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || b"_-".contains(&byte))
    {
        return Err(format!(
            "{FIELD}.job は workflow の job ID を指定してください"
        ));
    }
    let mode = match text("mode")? {
        "existing-entrypoint" => OxcCompareMode::ExistingEntrypoint {
            step: text("step")?.to_owned(),
        },
        "managed-step" if !object.contains_key("step") => OxcCompareMode::ManagedStep,
        _ => {
            return Err(format!(
                "{FIELD}.mode は既存 step を指定する existing-entrypoint または step を省く managed-step にしてください"
            ));
        }
    };
    Ok(OxcComparePlacement {
        workflow: workflow.to_owned(),
        job: job.to_owned(),
        mode,
    })
}

/// repo 直下からの相対 directory を重複なしの空でない配列で読む。
fn directories(
    object: &serde_json::Map<String, Value>,
    parent: &str,
    key: &str,
) -> Result<Vec<String>, String> {
    let name = format!("{parent}.{key}");
    let paths = object
        .get(key)
        .and_then(Value::as_array)
        .filter(|paths| !paths.is_empty())
        .ok_or_else(|| format!("{name} は空でない配列でなければなりません"))?;
    let mut directories: Vec<String> = Vec::new();
    for path in paths {
        let path = path
            .as_str()
            .filter(|path| relative_workspace(path))
            .ok_or_else(|| format!("{name} に不正な path があります: {path}"))?;
        if directories.iter().any(|known| known == path) {
            return Err(format!("{name} が重複しています: {path}"));
        }
        directories.push(path.to_owned());
    }
    Ok(directories)
}

/// `run:` にそのまま置くので、式（`${{`）と改行などの制御文字を受けない。水平タブは 1 行のままなので受ける。
fn single_line_command(command: &str) -> bool {
    !command.is_empty()
        && !command.contains("${{")
        && !command.chars().any(|ch| ch.is_control() && ch != '\t')
}

/// Rust の追加検査を1行の command として読む。
fn extra_steps(rust: &serde_json::Map<String, Value>) -> Result<Vec<String>, String> {
    let steps = match rust.get("extraSteps") {
        None => return Ok(Vec::new()),
        Some(Value::Array(steps)) => steps,
        Some(_) => return Err("ci.rust.extraSteps は配列でなければなりません".into()),
    };
    steps
        .iter()
        .enumerate()
        .map(|(index, step)| match step.as_str() {
            Some(command) if single_line_command(command) => Ok(command.to_owned()),
            _ => Err(format!(
                "ci.rust.extraSteps[{index}] は式（${{{{）と改行を含まない 1 行の command でなければなりません: {step}"
            )),
        })
        .collect()
}

/// `release.notes` を読む。`mode` が `ai` のときだけ `fallback` と `audience` を受け、必須にする。
fn release_notes(release: &Value) -> Result<Option<ReleaseNotes>, String> {
    let Some(notes) = release.get("notes") else {
        return Ok(None);
    };
    let notes = stack(
        notes,
        "release.notes",
        &["mode", "fallback", "language", "audience"],
    )?;
    let text = |key: &str| match notes.get(key) {
        None => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.as_str())),
        Some(value) => Err(format!("release.notes.{key} が不正です: {value}")),
    };
    let unknown = |key: &str, value: &str| format!("release.notes.{key} が不正です: {value}");
    let source = |key: &str| -> Result<Option<NotesSource>, String> {
        text(key)?
            .map(|value| match value {
                "changelog-additions" => Ok(NotesSource::ChangelogAdditions),
                "changelog-section" => Ok(NotesSource::ChangelogSection),
                other => Err(unknown(key, other)),
            })
            .transpose()
    };
    let required =
        |key: &str| format!("release.notes.mode が ai のときは release.notes.{key} が必要です");
    let mode = match text("mode")?.ok_or("release.notes.mode が必要です")? {
        "ai" => NotesMode::Ai {
            fallback: source("fallback")?.ok_or_else(|| required("fallback"))?,
            audience: match text("audience")?.ok_or_else(|| required("audience"))? {
                "private" => NotesAudience::Private,
                "public" => NotesAudience::Public,
                other => return Err(unknown("audience", other)),
            },
        },
        extract => {
            let source = source("mode")?.ok_or_else(|| unknown("mode", extract))?;
            if let Some(key) = ["fallback", "audience"]
                .into_iter()
                .find(|key| notes.contains_key(*key))
            {
                return Err(format!(
                    "release.notes.{key} は mode が ai のときだけ書けます"
                ));
            }
            NotesMode::Changelog(source)
        }
    };
    let language = match text("language")? {
        None | Some("ja") => NotesLanguage::Ja,
        Some("en") => NotesLanguage::En,
        Some(other) => return Err(unknown("language", other)),
    };
    Ok(Some(ReleaseNotes { mode, language }))
}

/// tag の分類に必要な欄だけを読む。歴史上の ci/adr/notes 等を現行 schema で検証しない。
pub fn release_tag_prefix(value: &Value) -> Result<crate::release_tag::TagPrefix, String> {
    let object = value.as_object().ok_or("JSON object が必要です")?;
    let release = object.get("release");
    if release.is_some_and(|value| !value.is_object()) {
        return Err("不正な release".to_owned());
    }
    match release.and_then(|release| release.get("tagPrefix")) {
        None => Ok(crate::release_tag::TagPrefix::default()),
        Some(Value::String(prefix)) => crate::release_tag::TagPrefix::new(prefix),
        Some(_) => Err("不正な release.tagPrefix".to_owned()),
    }
}

/// 固定 snapshot 用に書式と、その選択に必要な宣言だけを読む。
pub fn release_changelog_format(value: &Value) -> Result<ChangelogFormat, String> {
    let Some(release) = value.get("release") else {
        return Ok(ChangelogFormat::Monthly);
    };
    match release.get("changelogFormat") {
        None => Ok(ChangelogFormat::Monthly),
        Some(value) if value.as_str() == Some("keep-a-changelog") => {
            if release.get("changelogStamp").and_then(Value::as_bool) != Some(true) {
                return Err("release.changelogFormat requires release.changelogStamp: true".into());
            }
            if release_notes(release)?.is_some_and(|notes| notes.language != NotesLanguage::En) {
                return Err("release.changelogFormat requires release.notes.language: en".into());
            }
            Ok(ChangelogFormat::KeepAChangelog)
        }
        Some(_) => Err("release.changelogFormat must be \"keep-a-changelog\"".into()),
    }
}

/// Read the changelog source without loading unrelated settings from a fixed commit.
pub fn release_changelog_from_git_log(value: &Value) -> Result<bool, String> {
    let Some(release) = value.get("release") else {
        return Ok(false);
    };
    match release.get("changelog") {
        None => Ok(false),
        Some(Value::String(source)) if source == "git-log" => {
            if release.get("changelogStamp").and_then(Value::as_bool) == Some(true)
                || release.get("changelogFormat").is_some()
            {
                return Err("release.changelog git-log cannot be combined with changelog stamping or changelogFormat".into());
            }
            Ok(true)
        }
        Some(_) => Err("release.changelog must be \"git-log\"".into()),
    }
}

/// Python を置いてよい path。理由の無い例外は受けない。
fn python_allowed(value: &Value) -> Result<Vec<String>, String> {
    let Some(python) = value.get("python") else {
        return Ok(Vec::new());
    };
    python
        .get("allowed")
        .and_then(Value::as_array)
        .ok_or("python.allowed は path と reason の配列でなければなりません")?
        .iter()
        .map(|item| {
            let path = item["path"].as_str().unwrap_or_default();
            if path.split('/').any(|part| {
                matches!(part, "" | "." | "..") || part.contains(['*', '?', '[', ']', '\\'])
            }) {
                return Err(format!(
                    "python.allowed の path は repo 相対の file か directory で指定してください: {item}"
                ));
            }
            if item["reason"].as_str().is_none_or(|reason| reason.trim().is_empty()) {
                return Err(format!("python.allowed の {path} に reason がありません"));
            }
            Ok(path.to_owned())
        })
        .collect()
}

pub fn declaration(value: &Value) -> Result<Declaration, String> {
    let object = value.as_object().ok_or("JSON object が必要です")?;
    let integration_branch = optional_string(object, "integrationBranch")?;
    let docs_profile = optional_string(object, "docsProfile")?;
    let python_allowed = python_allowed(value)?;
    let adr_contract = adr_contract(value)?;
    let ci = ci_declaration(value)?;
    let release = match object.get("release") {
        None => None,
        Some(release) if release.is_object() => Some(release.clone()),
        Some(_) => return Err("不正な release".into()),
    };
    let tag_prefix = release_tag_prefix(value)?;
    let changelog_stamp = match release
        .as_ref()
        .and_then(|release| release.get("changelogStamp"))
    {
        None => false,
        Some(Value::Bool(enabled)) => *enabled,
        Some(_) => return Err("不正な release.changelogStamp".to_owned()),
    };
    let release_notes = release.as_ref().map(release_notes).transpose()?.flatten();
    let changelog_format = release_changelog_format(value)?;
    let changelog_from_git_log = release_changelog_from_git_log(value)?;
    let preflight_workflow = match &release {
        Some(release) => optional_string(release.as_object().expect("object"), "preflightWorkflow")
            .map_err(|_| "不正な release.preflightWorkflow".to_owned())?,
        None => None,
    };
    let mut platforms = Vec::new();
    if let Some(declared) = object.get("platforms") {
        let names = declared
            .as_array()
            .filter(|names| !names.is_empty())
            .ok_or("platforms は空でない配列でなければなりません")?;
        for name in names {
            let platform = name
                .as_str()
                .and_then(Platform::parse)
                .ok_or_else(|| format!("platforms に未知の OS があります: {name}"))?;
            if platforms.contains(&platform) {
                return Err(format!("platforms が重複しています: {name}"));
            }
            platforms.push(platform);
        }
        if preflight_workflow.is_none() {
            return Err("platforms を宣言するときは release.preflightWorkflow も必要です".into());
        }
    }
    let macos_preflight = match release
        .as_ref()
        .and_then(|value| value.get("macosPreflight"))
    {
        None => MacosPreflight::Github,
        Some(Value::String(value)) if value == "github" => MacosPreflight::Github,
        Some(Value::String(value)) if value == "mini" && platforms.contains(&Platform::Macos) => {
            MacosPreflight::Mini
        }
        Some(Value::String(value))
            if value == "mini-only" && platforms.contains(&Platform::Macos) =>
        {
            MacosPreflight::MiniOnly
        }
        Some(_) => {
            return Err(
                "release.macosPreflight は github か、macos を宣言した場合の mini または mini-only にしてください"
                    .into(),
            );
        }
    };
    let platform_check = match object.get("platformCheck") {
        None => None,
        Some(Value::Object(check)) => Some(check),
        Some(_) => return Err("不正な platformCheck".into()),
    };
    let field = |key: &str| platform_check.and_then(|check| check.get(key));
    let command = if let Some(value) = field("command") {
        if field("cargoWorkspace").is_some() || field("runIgnored").is_some() {
            return Err(
                "platformCheck.command は cargoWorkspace・runIgnored と併用できません".into(),
            );
        }
        let invalid = "platformCheck.command は実行ファイルで始まる空でない文字列配列が必要です";
        let argv = value
            .as_array()
            .ok_or(invalid)?
            .iter()
            .map(|arg| {
                arg.as_str()
                    .filter(|arg| !arg.contains('\0'))
                    .map(str::to_owned)
            })
            .collect::<Option<Vec<_>>>()
            .ok_or(invalid)?;
        if argv
            .first()
            .is_none_or(|name| name.is_empty() || name.starts_with('-') || name.contains('='))
        {
            return Err(invalid.into());
        }
        Some(argv)
    } else {
        None
    };
    let platform_check = PlatformCheck {
        command,
        generic_cpu: generic_cargo_cpu(object.get("platformCheck"))?,
        cargo_workspaces: match field("cargoWorkspace") {
            None => vec![".".into()],
            Some(Value::String(path)) if relative_workspace(path) => vec![path.clone()],
            Some(Value::Array(paths)) if !paths.is_empty() => {
                let mut workspaces = Vec::with_capacity(paths.len());
                for path in paths {
                    match path.as_str() {
                        Some(path)
                            if relative_workspace(path)
                                && !workspaces.iter().any(|known| known == path) =>
                        {
                            workspaces.push(path.to_owned());
                        }
                        _ => return Err("不正な platformCheck.cargoWorkspace".into()),
                    }
                }
                workspaces
            }
            Some(_) => return Err("不正な platformCheck.cargoWorkspace".into()),
        },
        bun: match field("bun") {
            None => false,
            Some(Value::Bool(bun)) => *bun,
            Some(_) => return Err("不正な platformCheck.bun".into()),
        },
        setup: match field("setup") {
            None => None,
            Some(Value::String(command)) if !command.is_empty() => Some(command.clone()),
            Some(_) => return Err("不正な platformCheck.setup".into()),
        },
        run_ignored: match field("runIgnored") {
            None => None,
            Some(Value::String(filter)) if !filter.is_empty() => Some(filter.clone()),
            Some(_) => return Err("不正な platformCheck.runIgnored".into()),
        },
    };
    Ok(Declaration {
        tag_prefix,
        docs_profile,
        python_allowed,
        integration_branch,
        platforms,
        platform_check,
        preflight_workflow,
        macos_preflight,
        release,
        release_notes,
        changelog_stamp,
        changelog_from_git_log,
        changelog_format,
        adr_contract,
        ci,
    })
}

pub fn hash_valid(hash: &str) -> bool {
    hash.len() == 64
        && hash
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn known_keys(value: &Value) -> bool {
    let Some(object) = value.as_object() else {
        return false;
    };
    !(object.keys().any(|key| {
        !matches!(
            key.as_str(),
            "version"
                | "sha256"
                | "integrationBranch"
                | "docsProfile"
                | "python"
                | "release"
                | "platforms"
                | "platformCheck"
                | "adrMigratedThrough"
                | "adrReservedNumbers"
                | "adrSanitizedNumbers"
                | "ci"
                | "fileNames"
        )
    }) || optional_string(object, "docsProfile").is_err()
        || python_allowed(value).is_err()
        || adr_contract(value).is_err()
        || ci_declaration(value).is_err()
        || object
            .get("fileNames")
            .is_some_and(|rules| !rules.is_object())
        || object
            .get("integrationBranch")
            .is_some_and(|branch| !branch.is_string())
        || object
            .get("release")
            .is_some_and(|release| !release.is_object()))
}

/// 版の固定を持たない宣言（道具を配る側の repo）の形。
pub fn known_unpinned_shape(value: &Value) -> bool {
    known_keys(value)
        && value.get("version").is_none()
        && value.get("sha256").is_none()
        && declaration(value).is_ok()
}

pub fn known_shape(value: &Value) -> bool {
    if !known_keys(value) {
        return false;
    }
    let object = value.as_object().expect("known keys");
    let Some(version) = object.get("version").and_then(Value::as_str) else {
        return false;
    };
    if version.split('.').count() != 3
        || !version
            .split('.')
            .all(|part| !part.is_empty() && part.parse::<u64>().is_ok())
    {
        return false;
    }
    let Some(hashes) = object.get("sha256").and_then(Value::as_object) else {
        return false;
    };
    (hashes.len() == 1 || hashes.len() == 2)
        && hashes.iter().all(|(target, hash)| {
            (target == LINUX_TARGET || target == MACOS_TARGET)
                && hash.as_str().is_some_and(hash_valid)
        })
        && hashes.contains_key(LINUX_TARGET)
        && (hashes.len() == 1 || hashes.contains_key(MACOS_TARGET))
}

/// 版の固定と `integrationBranch` を書き換える。ADR 番号の契約は今の値のまま残す。
pub fn rewrite(
    current: Option<&Value>,
    pin: Pin<'_>,
    branch: Option<&str>,
) -> Result<Vec<u8>, String> {
    rewrite_value(current, pin, branch).and_then(|value| to_bytes(&value))
}

/// [`rewrite`] に加えて、ADR 番号の契約を台帳の値に揃える。`None` なら契約の欄を消す。
pub fn rewrite_with_adr_contract(
    current: Option<&Value>,
    pin: Pin<'_>,
    branch: Option<&str>,
    contract: Option<&AdrContract>,
) -> Result<Vec<u8>, String> {
    let mut value = rewrite_value(current, pin, branch)?;
    let object = value.as_object_mut().ok_or("manifest_invalid")?;
    let [migrated, reserved, sanitized] = ADR_CONTRACT_KEYS;
    // 既にある欄は位置を保ったまま値だけを替え、消すときも他の欄の並びを動かさない。
    // 並びが変わると、揃っている宣言まで書き換えの対象に見える。
    let values = [
        (
            migrated,
            contract.and_then(|contract| contract.migrated_through.map(|number| json!(number))),
        ),
        (
            reserved,
            contract.map(|contract| json!(contract.reserved_numbers)),
        ),
        (
            sanitized,
            contract.map(|contract| json!(contract.sanitized_numbers)),
        ),
    ];
    for (key, value) in values {
        match value {
            Some(value) => {
                object.insert(key.into(), value);
            }
            None => {
                object.shift_remove(key);
            }
        }
    }
    to_bytes(&value)
}

fn to_bytes(value: &Value) -> Result<Vec<u8>, String> {
    Ok(format!(
        "{}\n",
        serde_json::to_string_pretty(value).map_err(|e| e.to_string())?
    )
    .into_bytes())
}

fn rewrite_value(
    current: Option<&Value>,
    pin: Pin<'_>,
    branch: Option<&str>,
) -> Result<Value, String> {
    let known = match pin {
        Pin::Unpinned => current.is_some_and(known_unpinned_shape),
        _ => current.is_none_or(known_shape),
    };
    if !known {
        return Err("manifest_invalid".into());
    }
    let mut value = current.cloned().unwrap_or_else(|| json!({}));
    let object = value.as_object_mut().ok_or("manifest_invalid")?;
    match pin {
        Pin::Legacy { version, linux } => {
            if !hash_valid(linux) {
                return Err("manifest_invalid".into());
            }
            object.insert("version".into(), json!(version));
            object.insert("sha256".into(), json!({LINUX_TARGET: linux}));
        }
        Pin::Resolver {
            version,
            linux,
            macos,
        } => {
            if !hash_valid(linux) || !hash_valid(macos) {
                return Err("manifest_invalid".into());
            }
            object.insert("version".into(), json!(version));
            object.insert(
                "sha256".into(),
                json!({LINUX_TARGET: linux, MACOS_TARGET: macos}),
            );
        }
        Pin::KeepResolver => {
            if current.is_none_or(|value| {
                value["sha256"]
                    .as_object()
                    .is_none_or(|hashes| hashes.len() != 2)
            }) {
                return Err("resolver_manifest_missing".into());
            }
        }
        Pin::Unpinned => {}
    }
    match branch {
        Some(branch) => {
            object.insert("integrationBranch".into(), json!(branch));
        }
        None => {
            object.remove("integrationBranch");
        }
    }
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(files: &[&str]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for file in files {
            let path = dir.path().join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "{}").unwrap();
        }
        dir
    }

    #[test]
    fn docs_profile_name_is_preserved_and_shape_checked_without_defining_rules() {
        let value = json!({"docsProfile": "public-independent"});
        assert!(known_unpinned_shape(&value));
        assert_eq!(
            declaration(&value).unwrap().docs_profile.as_deref(),
            Some("public-independent")
        );
        let rewritten = rewrite(Some(&value), Pin::Unpinned, None).unwrap();
        let rewritten: Value = serde_json::from_slice(&rewritten).unwrap();
        assert_eq!(rewritten["docsProfile"], "public-independent");
        assert!(declaration(&json!({})).unwrap().docs_profile.is_none());
        for invalid in [json!(""), json!(null), json!(false), json!([]), json!({})] {
            let value = json!({"docsProfile": invalid});
            assert!(declaration(&value).is_err());
            assert!(!known_unpinned_shape(&value));
        }
    }

    #[test]
    fn changelog_stamp_declaration_is_boolean_and_defaults_to_false() {
        assert!(
            declaration(&json!({"release":{"changelogStamp":true}}))
                .unwrap()
                .changelog_stamp
        );
        for value in [
            json!({}),
            json!({"release":{}}),
            json!({"release":{"changelogStamp":false}}),
        ] {
            assert!(!declaration(&value).unwrap().changelog_stamp);
        }
        for value in [json!("true"), json!(1), json!(null), json!([]), json!({})] {
            let error = declaration(&json!({"release":{"changelogStamp":value}})).unwrap_err();
            assert!(error.contains("changelogStamp"), "{error}");
        }
    }

    #[test]
    fn keep_a_changelog_requires_an_explicit_stamp_and_english_notes() {
        let valid = json!({"release":{
            "changelogFormat":"keep-a-changelog",
            "changelogStamp":true,
            "notes":{"mode":"changelog-section","language":"en"}
        }});
        assert_eq!(
            declaration(&valid).unwrap().changelog_format,
            ChangelogFormat::KeepAChangelog
        );
        for release in [
            json!({"changelogFormat":"unknown","changelogStamp":true}),
            json!({"changelogFormat":true,"changelogStamp":true}),
            json!({"changelogFormat":"keep-a-changelog"}),
            json!({"changelogFormat":"keep-a-changelog","changelogStamp":false}),
            json!({"changelogFormat":"keep-a-changelog","changelogStamp":true,
                   "notes":{"mode":"changelog-additions"}}),
        ] {
            let error = declaration(&json!({"release":release})).unwrap_err();
            assert!(error.contains("changelogFormat"), "{error}");
        }
    }

    #[test]
    fn locate_reads_current_and_rejects_retired_placements() {
        assert_eq!(locate(tree(&[PATH]).path()), Ok(Some(PATH)));
        let error = locate(tree(&[LEGACY_PATH]).path()).unwrap_err();
        assert!(error.starts_with("manifest_legacy:"), "{error}");
        assert_eq!(locate(tree(&[]).path()), Ok(None));
        let error = locate(tree(&[PATH, LEGACY_PATH]).path()).unwrap_err();
        assert!(error.starts_with("manifest_duplicated"), "{error}");
        assert!(
            error.contains(PATH) && error.contains(LEGACY_PATH),
            "{error}"
        );
    }

    #[test]
    fn locate_in_judges_within_one_source() {
        let only =
            |present: &'static [&'static str]| locate_in(move |path| Ok(present.contains(&path)));
        assert_eq!(only(&[PATH]), Ok(Some(PATH)));
        let error = only(&[LEGACY_PATH]).unwrap_err();
        assert!(error.starts_with("manifest_legacy:"), "{error}");
        assert_eq!(only(&[]), Ok(None));
        let error = only(&[PATH, LEGACY_PATH]).unwrap_err();
        assert!(error.starts_with("manifest_duplicated"), "{error}");
        assert_eq!(
            locate_in(|_| Err("index を読めません".to_owned())),
            Err("index を読めません".to_owned())
        );
    }

    // OS 宣言の fixture の正本は `packages/action/tests/fixtures/platform-declarations.json`。
    // この crate は公開する workspace の外を読まないので、使う case だけを同じ名前で写す。
    // 正本の全 case に対する `declaration()` の判定は `tools/develop-core/tests/platform_declaration_parity.rs`
    // が照合する。
    fn manifest(name: &str) -> Value {
        match name {
            "valid-linux-macos" => json!({
                "integrationBranch": "develop",
                "platforms": ["linux", "macos"],
                "platformCheck": {
                    "cargoWorkspace": "tools",
                    "bun": true,
                    "setup": "./bin/ci-install --frozen-lockfile"
                },
                "release": {
                    "preflightWorkflow": "ci.yml",
                    "versionFiles": [{"path": "tools/Cargo.toml", "kind": "cargo-workspace"}]
                }
            }),
            "multi-workspace-run-ignored" => json!({
                "platforms": ["linux", "macos"],
                "platformCheck": {
                    "cargoWorkspace": ["tools", "packages/cli"],
                    "bun": true,
                    "setup": "./bin/ci-install --frozen-lockfile",
                    "runIgnored": "kind(lib) | kind(bin)"
                },
                "release": {"preflightWorkflow": "platform-check.yml"}
            }),
            "invalid-unknown-os" => json!({
                "platforms": ["linux", "freebsd"],
                "release": {"preflightWorkflow": "ci.yml"}
            }),
            "invalid-missing-preflight" => json!({
                "platforms": ["linux", "macos"],
                "release": {
                    "versionFiles": [{"path": "tools/Cargo.toml", "kind": "cargo-workspace"}]
                }
            }),
            _ => panic!("{name} is not copied from the shared fixture"),
        }
    }

    #[test]
    fn manifest_without_pin_reads_platform_declaration() {
        let declared = declaration(&manifest("valid-linux-macos")).unwrap();
        assert_eq!(declared.platforms, [Platform::Linux, Platform::Macos]);
        assert_eq!(
            declared.platform_check,
            PlatformCheck {
                command: None,
                generic_cpu: false,
                cargo_workspaces: vec!["tools".into()],
                bun: true,
                setup: Some("./bin/ci-install --frozen-lockfile".into()),
                run_ignored: None,
            }
        );
        assert_eq!(declared.preflight_workflow.as_deref(), Some("ci.yml"));
        assert_eq!(declared.integration_branch.as_deref(), Some("develop"));
        assert!(
            declared
                .release
                .is_some_and(|release| release["versionFiles"].is_array())
        );
    }

    #[test]
    fn platform_check_reads_workspace_list_and_ignored_filter() {
        let declared = declaration(&manifest("multi-workspace-run-ignored")).unwrap();
        assert_eq!(
            declared.platform_check,
            PlatformCheck {
                command: None,
                generic_cpu: false,
                cargo_workspaces: vec!["tools".into(), "packages/cli".into()],
                bun: true,
                setup: Some("./bin/ci-install --frozen-lockfile".into()),
                run_ignored: Some("kind(lib) | kind(bin)".into()),
            }
        );
        for check in [
            json!({"cargoWorkspace": []}),
            json!({"cargoWorkspace": ["tools", "tools"]}),
            json!({"cargoWorkspace": ["tools", "../cli"]}),
            json!({"cargoWorkspace": ["tools", 1]}),
            json!({"runIgnored": ""}),
            json!({"runIgnored": true}),
        ] {
            assert!(
                declaration(&json!({"platformCheck": check})).is_err(),
                "{check}"
            );
        }
    }

    #[test]
    fn platform_check_preserves_command_argv() {
        let check = json!({"command": ["cargo", "xtask", "check", "with space", ""]});
        let declared = declaration(&json!({"platformCheck": check})).unwrap();
        assert_eq!(
            declared.platform_check.command.unwrap(),
            ["cargo", "xtask", "check", "with space", ""]
        );
        for invalid in [
            json!({"command": "cargo xtask check"}),
            json!({"command": ["cargo"], "cargoWorkspace": "."}),
            json!({"command": ["cargo"], "runIgnored": "all()"}),
        ] {
            assert!(declaration(&json!({"platformCheck": invalid})).is_err());
        }
    }

    #[test]
    fn absent_declaration_has_no_platforms_and_default_check() {
        let declared = declaration(&json!({"version": "0.1.0"})).unwrap();
        assert!(declared.platforms.is_empty());
        assert_eq!(
            declared.platform_check,
            PlatformCheck {
                command: None,
                generic_cpu: false,
                cargo_workspaces: vec![".".into()],
                bun: false,
                setup: None,
                run_ignored: None,
            }
        );
        assert_eq!(declared.preflight_workflow, None);
        assert_eq!(declared.integration_branch, None);
    }

    #[test]
    fn invalid_platform_declarations_are_refused() {
        assert!(declaration(&manifest("invalid-unknown-os")).is_err());
        assert!(declaration(&manifest("invalid-missing-preflight")).is_err());
        let release = json!({"preflightWorkflow": "ci.yml"});
        for platforms in [
            json!([]),
            json!(["linux", "linux"]),
            json!(["Linux"]),
            json!("linux"),
        ] {
            assert!(
                declaration(&json!({"platforms": platforms, "release": release})).is_err(),
                "{platforms}"
            );
        }
        assert!(declaration(&json!({"platformCheck": {"bun": "yes"}})).is_err());
        assert!(declaration(&json!({"integrationBranch": 1})).is_err());
        assert!(declaration(&json!(null)).is_err());
    }

    #[test]
    fn rewrite_keeps_platform_declaration() {
        let mut current = manifest("valid-linux-macos");
        current["version"] = json!("0.1.0");
        current["sha256"] = json!({LINUX_TARGET: "a".repeat(64)});
        assert!(known_shape(&current));
        let hash = "b".repeat(64);
        let bytes = rewrite(
            Some(&current),
            Pin::Legacy {
                version: "0.1.1",
                linux: &hash,
            },
            Some("develop"),
        )
        .unwrap();
        let next: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(next["version"], "0.1.1");
        assert_eq!(next["platforms"], current["platforms"]);
        assert_eq!(next["platformCheck"], current["platformCheck"]);
        assert_eq!(next["release"], current["release"]);
    }

    #[test]
    fn adr_contract_is_read_only_when_a_contract_key_is_declared() {
        assert_eq!(
            adr_contract(&json!({"integrationBranch": "develop"})).unwrap(),
            None
        );
        assert_eq!(
            adr_contract(&json!({"adrMigratedThrough": 21, "adrReservedNumbers": [20]})).unwrap(),
            Some(AdrContract {
                migrated_through: Some(21),
                reserved_numbers: vec![20],
                sanitized_numbers: vec![],
            })
        );
        let declared = declaration(&json!({"adrSanitizedNumbers": [1, 4]})).unwrap();
        assert_eq!(
            declared.adr_contract,
            Some(AdrContract {
                migrated_through: None,
                reserved_numbers: vec![],
                sanitized_numbers: vec![1, 4],
            })
        );
        for invalid in [
            json!({"adrMigratedThrough": -1}),
            json!({"adrMigratedThrough": "21"}),
            json!({"adrMigratedThrough": 4_294_967_296_u64}),
            json!({"adrReservedNumbers": 20}),
            json!({"adrSanitizedNumbers": [1.5]}),
        ] {
            assert!(adr_contract(&invalid).is_err(), "{invalid}");
            assert!(declaration(&invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn ci_bun_test_accepts_the_optional_declaration() {
        for test in [
            json!({"command": "bun run test", "shards": 1}),
            json!({"command": "bun run test", "shards": 2,
                "prepareUses": "./.github/actions/web-codegen",
                "build": "bun run --filter='@example/web' build:ci"}),
            json!({"command": "bun run test", "shards": 1000}),
        ] {
            let manifest = json!({"ci": {"bun": {"dirs": ["."], "test": test}}});
            assert!(ci_declaration(&manifest).is_ok(), "{manifest}");
        }
    }

    #[test]
    fn ci_bun_test_rejects_invalid_values_before_generation() {
        for (key, value) in [
            ("command", json!("")),
            ("command", json!("  ")),
            ("command", json!("bun run test\necho extra")),
            ("command", json!("bun run test\r")),
            ("command", json!("echo ${{ github.ref }}")),
            ("command", json!(false)),
            ("command", Value::Null),
            ("build", json!("")),
            ("build", json!("bun run build\n")),
            ("build", json!(true)),
            ("build", Value::Null),
            ("shards", json!(0)),
            ("shards", json!(-1)),
            ("shards", json!(1.5)),
            ("shards", json!("2")),
            ("prepareUses", json!("owner/action@ref")),
            ("prepareUses", json!("../action")),
            ("prepareUses", json!("./../action")),
            ("prepareUses", json!("./.github/../../action")),
            ("prepareUses", json!("./.github/action\n")),
            ("prepareUses", json!("./")),
            ("prepareUses", Value::Null),
            ("unknown", json!(true)),
        ] {
            let mut test = json!({"command": "bun run test", "shards": 2});
            test[key] = value;
            let manifest = json!({"ci": {"bun": {"dirs": ["."], "test": test}}});
            let error = ci_declaration(&manifest).unwrap_err();
            assert!(
                error.contains(&format!("ci.bun.test.{key}")),
                "{manifest}: {error}"
            );
        }
        for test in [
            json!({}),
            json!(null),
            json!(false),
            json!({"command": "test"}),
        ] {
            assert!(
                ci_declaration(&json!({"ci": {"bun": {"dirs": ["."], "test": test}}})).is_err()
            );
        }
    }

    #[test]
    fn rust_jobs_form_an_exact_partition() {
        let manifest = |jobs: Value, record_only_skip: bool| {
            json!({"ci": {"recordOnlySkip": record_only_skip, "rust": {
                "workspaces": ["."], "extraSteps": ["cargo xtask first", "cargo xtask second"],
                "jobs": jobs
            }}})
        };
        let valid = json!([
            {"name": "integration", "extraSteps": [1]},
            {"name": "nextest", "checks": ["test"]},
            {"name": "lint", "checks": ["clippy", "fmt"], "extraSteps": [0]}
        ]);
        assert!(ci_declaration(&manifest(valid.clone(), false)).is_ok());

        for (job, key, value, expected) in [
            (0, "extraSteps", json!([]), "空"),
            (0, "extraSteps", json!([0]), "extraSteps[0] が重複"),
            (0, "extraSteps", json!([2]), "extraSteps[2] は範囲外"),
            (0, "extraSteps", json!([-1]), "0 以上"),
            (0, "extraSteps", json!(["1"]), "0 以上"),
            (1, "checks", json!(["fmt"]), "fmt が重複"),
            (1, "checks", json!(["miri"]), "miri"),
            (1, "name", json!("integration"), "integration が重複"),
            (1, "name", json!("-nextest"), "-nextest"),
            (1, "name", json!("Nextest"), "Nextest"),
            (1, "name", json!("next_est"), "next_est"),
            (1, "name", json!(""), "name"),
            (1, "unknown", json!(true), "未知"),
            (2, "checks", json!(["clippy"]), "fmt が未割り当て"),
            (2, "extraSteps", json!([]), "extraSteps[0] が未割り当て"),
        ] {
            let mut invalid = valid.clone();
            invalid[job][key] = value;
            let error = ci_declaration(&manifest(invalid, false)).unwrap_err();
            assert!(
                error.contains("ci.rust.jobs") && error.contains(expected),
                "{error}"
            );
        }
        for invalid in [json!([]), json!([valid[0].clone()]), json!({}), Value::Null] {
            let error = ci_declaration(&manifest(invalid, false)).unwrap_err();
            assert!(
                error.contains("ci.rust.jobs") && error.contains("2"),
                "{error}"
            );
        }
        let error = ci_declaration(&manifest(valid, true)).unwrap_err();
        assert!(
            error.contains("ci.rust.jobs") && error.contains("ci.recordOnlySkip"),
            "{error}"
        );
    }

    #[test]
    fn ci_declaration_reads_rust_and_bun_stacks() {
        let declared = declaration(&json!({"ci": {
            "rust": {
                "workspaces": ["tools", "packages/cli"],
                "extraSteps": ["cargo xtask record-root"]
            },
            "bun": {"dirs": ["."]}
        }}))
        .unwrap();
        assert_eq!(
            declared.ci,
            Some(CiDeclaration {
                generic_cpu: false,
                record_only_skip: false,
                skip_docs_only_push: false,
                file_name_check: FileNameCheck::Off,
                rust: Some(RustCi {
                    workspaces: vec!["tools".into(), "packages/cli".into()],
                    test_runner: "cargo".into(),
                    cache_toolchain: false,
                    runner_disk_headroom: false,
                    fetch_history: false,
                    extra_steps: vec!["cargo xtask record-root".into()],
                    jobs: None,
                }),
                bun: Some(BunCi {
                    dirs: vec![".".into()],
                    ci_install: false,
                    tsrs_compare: false,
                    oxc: OxcMode::Off,
                    oxc_compare_placement: None,
                    test: None,
                }),
            })
        );
        let rust_only = ci_declaration(&json!({"ci": {"rust": {"workspaces": ["."]}}}))
            .unwrap()
            .unwrap();
        assert_eq!(
            rust_only.rust.map(|rust| rust.extra_steps),
            Some(Vec::new())
        );
        assert_eq!(rust_only.bun, None);
        // 水平タブは 1 行のままなので受ける。
        let tab = ci_declaration(
            &json!({"ci": {"rust": {"workspaces": ["."], "extraSteps": ["cargo\ttest"]}}}),
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            tab.rust.map(|rust| rust.extra_steps),
            Some(vec!["cargo\ttest".into()])
        );
        assert_eq!(ci_declaration(&json!({"release": {}})).unwrap(), None);
        let ci_install =
            ci_declaration(&json!({"ci": {"bun": {"dirs": ["."], "ciInstall": true}}}))
                .unwrap()
                .unwrap();
        assert_eq!(ci_install.bun.map(|bun| bun.ci_install), Some(true));
    }

    #[test]
    fn docs_only_push_is_a_strict_opt_in_exclusive_with_record_only_skip() {
        let mut manifest = json!({"ci":{"rust":{"workspaces":["."]},"skipDocsOnlyPush":true}});
        assert!(
            ci_declaration(&manifest)
                .unwrap()
                .unwrap()
                .skip_docs_only_push
        );
        for flag in [None, Some(false), Some(true)] {
            let mut value = json!({"ci":{"rust":{"workspaces":["."]}}});
            if let Some(flag) = flag {
                value["ci"]["skipDocsOnlyPush"] = json!(flag);
            }
            assert_eq!(
                ci_declaration(&value).unwrap().unwrap().skip_docs_only_push,
                flag.unwrap_or(false)
            );
        }
        assert!(ci_declaration(&json!({"ci":{"skipDocsOnlyPush":true}})).is_err());
        assert!(
            ci_declaration(
                &json!({"ci":{"rust":{"workspaces":["."]},"skipDocsOnlyPush":false,"unknown":true}})
            )
            .is_err()
        );
        for invalid in [json!(null), json!("true"), json!(1), json!([]), json!({})] {
            manifest["ci"]["skipDocsOnlyPush"] = invalid;
            let error = ci_declaration(&manifest).unwrap_err();
            assert!(
                error.contains("ci.skipDocsOnlyPush") && error.contains("真偽値"),
                "{error}"
            );
        }
        manifest["ci"]["skipDocsOnlyPush"] = json!(true);
        manifest["ci"]["recordOnlySkip"] = json!(true);
        let error = ci_declaration(&manifest).unwrap_err();
        assert!(
            error.contains("ci.skipDocsOnlyPush") && error.contains("ci.recordOnlySkip"),
            "{error}"
        );
    }

    #[test]
    fn rust_ci_runner_and_toolchain_cache_are_strict_opt_ins() {
        for (runner, cache) in [
            (None, None),
            (Some("cargo"), Some(false)),
            (Some("nextest"), Some(true)),
        ] {
            let mut rust = json!({"workspaces": ["tools"]});
            if let Some(runner) = runner {
                rust["testRunner"] = json!(runner);
            }
            if let Some(cache) = cache {
                rust["cacheToolchain"] = json!(cache);
            }
            let declared = ci_declaration(&json!({"ci": {"rust": rust}}))
                .unwrap()
                .unwrap();
            let rust = declared.rust.unwrap();
            assert_eq!(rust.test_runner, runner.unwrap_or("cargo"));
            assert_eq!(rust.cache_toolchain, cache.unwrap_or(false));
        }
        for invalid in [json!(null), json!(true), json!(0), json!("other")] {
            let error = ci_declaration(
                &json!({"ci": {"rust": {"workspaces": ["tools"], "testRunner": invalid}}}),
            )
            .unwrap_err();
            assert!(error.contains("ci.rust.testRunner"), "{error}");
        }
        for invalid in [json!(null), json!("true"), json!(0)] {
            let error = ci_declaration(
                &json!({"ci": {"rust": {"workspaces": ["tools"], "cacheToolchain": invalid}}}),
            )
            .unwrap_err();
            assert!(error.contains("ci.rust.cacheToolchain"), "{error}");
        }
    }

    #[test]
    fn rust_history_is_boolean_and_defaults_to_false() {
        for enabled in [None, Some(false), Some(true)] {
            let mut value = json!({"ci": {"rust": {"workspaces": ["tools"]}}});
            if let Some(enabled) = enabled {
                value["ci"]["rust"]["fetchHistory"] = json!(enabled);
            }
            let rust = ci_declaration(&value).unwrap().unwrap().rust.unwrap();
            assert_eq!(rust.fetch_history, enabled.unwrap_or(false));
        }
        for invalid in [json!(null), json!("true"), json!(0)] {
            let error = ci_declaration(&json!({"ci": {"rust": {
                "workspaces": ["tools"], "fetchHistory": invalid
            }}}))
            .unwrap_err();
            assert!(error.contains("ci.rust.fetchHistory"), "{error}");
        }
    }

    #[test]
    fn record_only_skip_is_strict_and_does_not_replace_a_stack() {
        for flag in [None, Some(json!(false)), Some(json!(true))] {
            let mut value = json!({"ci": {"bun": {"dirs": ["."]}}});
            if let Some(flag) = flag {
                value["ci"]["recordOnlySkip"] = flag;
            }
            assert!(ci_declaration(&value).is_ok(), "{value}");
        }
        for flag in [json!(null), json!("true"), json!(1), json!([]), json!({})] {
            let value = json!({"ci": {"recordOnlySkip": flag, "bun": {"dirs": ["."]}}});
            assert!(
                ci_declaration(&value)
                    .unwrap_err()
                    .contains("ci.recordOnlySkip")
            );
        }
        for flag in [true, false] {
            assert!(ci_declaration(&json!({"ci": {"recordOnlySkip": flag}})).is_err());
        }
    }

    #[test]
    fn ci_declaration_refuses_expressions_newlines_and_broken_shapes() {
        let step = |step: &str| json!({"ci": {"rust": {"workspaces": ["."], "extraSteps": ["cargo test", step]}}});
        for (invalid, named) in [
            (step("echo ${{ github.ref }}"), "ci.rust.extraSteps[1]"),
            (
                step("cargo test\ncurl example.com"),
                "ci.rust.extraSteps[1]",
            ),
            (step("cargo test\r"), "ci.rust.extraSteps[1]"),
            (step(""), "ci.rust.extraSteps[1]"),
            (json!({"ci": {}}), "ci"),
            (json!({"ci": []}), "ci"),
            (json!({"ci": {"rust": {}}}), "ci.rust.workspaces"),
            (
                json!({"ci": {"rust": {"workspaces": []}}}),
                "ci.rust.workspaces",
            ),
            (
                json!({"ci": {"rust": {"workspaces": "tools"}}}),
                "ci.rust.workspaces",
            ),
            (
                json!({"ci": {"rust": {"workspaces": [1]}}}),
                "ci.rust.workspaces",
            ),
            (
                json!({"ci": {"rust": {"workspaces": ["../x"]}}}),
                "ci.rust.workspaces",
            ),
            (
                json!({"ci": {"rust": {"workspaces": [".", "."]}}}),
                "ci.rust.workspaces",
            ),
            (
                json!({"ci": {"rust": {"workspaces": ["."], "extraSteps": "x"}}}),
                "ci.rust.extraSteps",
            ),
            (
                json!({"ci": {"rust": {"workspaces": ["."], "extraSteps": [1]}}}),
                "ci.rust.extraSteps[0]",
            ),
            (
                json!({"ci": {"rust": {"workspaces": ["."], "fmt": false}}}),
                "ci.rust.fmt",
            ),
            (json!({"ci": {"rust": true}}), "ci.rust"),
            (json!({"ci": {"bun": {}}}), "ci.bun.dirs"),
            (json!({"ci": {"bun": {"dirs": ["./web"]}}}), "ci.bun.dirs"),
            // 改行は YAML の引用の中で空白へ折り畳まれ、別の directory になる。
            (
                json!({"ci": {"bun": {"dirs": ["web\n          app"]}}}),
                "ci.bun.dirs",
            ),
            (
                json!({"ci": {"rust": {"workspaces": ["tools\r"]}}}),
                "ci.rust.workspaces",
            ),
            (
                json!({"ci": {"bun": {"dirs": ["."], "typecheck": "tsc"}}}),
                "ci.bun.typecheck",
            ),
            (
                json!({"ci": {"bun": {"dirs": ["."], "ciInstall": "true"}}}),
                "ci.bun.ciInstall",
            ),
            (json!({"ci": {"go": {}}}), "ci.go"),
        ] {
            let error = ci_declaration(&invalid).expect_err(&invalid.to_string());
            assert!(error.contains(named), "{invalid}: {error}");
            assert!(declaration(&invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn ci_declaration_is_a_known_key_and_survives_rewrite() {
        let ci = json!({"rust": {"workspaces": ["."], "extraSteps": ["cargo xtask check"]}});
        let mut pin = json!({"version": "0.1.0", "sha256": {LINUX_TARGET: "a".repeat(64)}});
        pin["ci"] = ci.clone();
        assert!(known_shape(&pin));
        let hash = "b".repeat(64);
        let next: Value = serde_json::from_slice(
            &rewrite(
                Some(&pin),
                Pin::Legacy {
                    version: "0.1.1",
                    linux: &hash,
                },
                None,
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(next["ci"], ci);
        pin["ci"]["rust"]["extraSteps"] = json!(["echo ${{ secrets.TOKEN }}"]);
        assert!(!known_shape(&pin));

        let own = json!({"release": {"versionFiles": []}, "ci": {"bun": {"dirs": ["."]}}});
        let bytes = rewrite(Some(&own), Pin::Unpinned, None).unwrap();
        assert_eq!(bytes, to_bytes(&own).unwrap());
        let broken = json!({"ci": {"bun": {"dirs": "."}}});
        assert!(rewrite(Some(&broken), Pin::Unpinned, None).is_err());
    }

    #[test]
    fn release_tag_prefix_rejects_invalid_declarations() {
        for prefix in [
            json!(""),
            json!(null),
            json!(7),
            json!(true),
            json!([]),
            json!("release/"),
            json!("1release-"),
            json!("-release-"),
            json!(".release-"),
            json!("re..lease-"),
            json!("re/lease-"),
            json!("release "),
            json!("rélease-"),
            json!("release.."),
            json!("release1"),
            json!("release."),
        ] {
            let value = json!({"release": {"tagPrefix": prefix}});
            let error = declaration(&value).expect_err("invalid tagPrefix must fail");
            assert!(error.contains("release.tagPrefix"), "{value}: {error}");
        }
    }

    #[test]
    fn declared_release_tag_rule_round_trips_strict_versions() {
        use crate::release_tag::Version;
        let version = Version {
            major: 1,
            minor: 2,
            patch: 3,
        };
        for (release, expected) in [
            (json!({}), "v1.2.3"),
            (json!({"tagPrefix":"v"}), "v1.2.3"),
            (json!({"tagPrefix":"release-"}), "release-1.2.3"),
        ] {
            let rule = declaration(&json!({"release":release})).unwrap().tag_prefix;
            assert_eq!(rule.format(version), expected);
            assert_eq!(rule.parse(expected), Some(version));
            for malformed in [
                "+1.2.3",
                "01.2.3",
                "1.02.3",
                "1.2.03",
                "1.2",
                "1.2.3.4",
                "1.2.3-rc1",
                "1.2.3+build",
                "18446744073709551616.2.3",
            ] {
                let tag = expected.replace("1.2.3", malformed);
                assert_eq!(rule.parse(&tag), None, "{tag}");
            }
            assert_eq!(rule.parse("unrelated-1.2.3"), None);
        }
        assert_eq!(
            declaration(&json!({})).unwrap().tag_prefix.format(version),
            "v1.2.3"
        );
    }

    #[test]
    fn known_shape_accepts_adr_contract_and_refuses_a_broken_one() {
        let mut pin = json!({"version": "0.1.0", "sha256": {LINUX_TARGET: "a".repeat(64)}});
        pin["adrMigratedThrough"] = json!(9);
        pin["adrReservedNumbers"] = json!([]);
        pin["adrSanitizedNumbers"] = json!([1, 4, 5]);
        assert!(known_shape(&pin));
        pin["adrReservedNumbers"] = json!("20");
        assert!(!known_shape(&pin));
    }

    #[test]
    fn rewrite_with_adr_contract_replaces_or_removes_the_contract_keys() {
        let hash = "b".repeat(64);
        let pin = || Pin::Legacy {
            version: "0.1.1",
            linux: &hash,
        };
        let current = json!({
            "version": "0.1.0",
            "sha256": {LINUX_TARGET: "a".repeat(64)},
            "adrMigratedThrough": 3,
            "adrSanitizedNumbers": [2]
        });
        let contract = AdrContract {
            migrated_through: Some(9),
            reserved_numbers: vec![],
            sanitized_numbers: vec![1, 4, 5],
        };
        let next: Value = serde_json::from_slice(
            &rewrite_with_adr_contract(Some(&current), pin(), None, Some(&contract)).unwrap(),
        )
        .unwrap();
        assert_eq!(next["adrMigratedThrough"], 9);
        assert_eq!(next["adrReservedNumbers"], json!([]));
        assert_eq!(next["adrSanitizedNumbers"], json!([1, 4, 5]));

        let removed: Value = serde_json::from_slice(
            &rewrite_with_adr_contract(Some(&current), pin(), None, None).unwrap(),
        )
        .unwrap();
        for key in ADR_CONTRACT_KEYS {
            assert!(removed.get(key).is_none(), "{key}");
        }

        let own = json!({"release": {"versionFiles": []}, "adrMigratedThrough": 3});
        let next: Value = serde_json::from_slice(
            &rewrite_with_adr_contract(Some(&own), Pin::Unpinned, Some("develop"), Some(&contract))
                .unwrap(),
        )
        .unwrap();
        assert_eq!(next["integrationBranch"], "develop");
        assert_eq!(next["adrMigratedThrough"], 9);
        assert!(next.get("version").is_none() && next.get("sha256").is_none());
        // 版の固定を持たない宣言は、無いときも固定を持つときも書き換えない。
        assert!(rewrite_with_adr_contract(None, Pin::Unpinned, None, None).is_err());
        assert!(rewrite_with_adr_contract(Some(&current), Pin::Unpinned, None, None).is_err());

        // 揃っている宣言は、欄の並びにかかわらず同じ bytes のまま書き戻す（drift に見せない）。
        for synced in [
            json!({
                "integrationBranch": "develop",
                "release": {"versionFiles": []},
                "adrMigratedThrough": 9,
                "adrReservedNumbers": [],
                "adrSanitizedNumbers": [1, 4, 5]
            }),
            json!({
                "adrMigratedThrough": 9,
                "adrReservedNumbers": [],
                "adrSanitizedNumbers": [1, 4, 5],
                "integrationBranch": "develop",
                "release": {"versionFiles": []}
            }),
        ] {
            assert_eq!(
                rewrite_with_adr_contract(
                    Some(&synced),
                    Pin::Unpinned,
                    Some("develop"),
                    Some(&contract)
                )
                .unwrap(),
                to_bytes(&synced).unwrap(),
                "{synced}"
            );
        }

        // 契約を扱わない書き換え（resolver の切り替え）は、今の契約をそのまま残す。
        let kept: Value =
            serde_json::from_slice(&rewrite(Some(&current), pin(), None).unwrap()).unwrap();
        assert_eq!(kept["adrMigratedThrough"], 3);
        assert_eq!(kept["adrSanitizedNumbers"], json!([2]));
    }

    #[test]
    fn release_notes_is_read_from_the_release_declaration() {
        let notes = |notes: Value| declaration(&json!({"release": {"notes": notes}}));
        assert_eq!(
            declaration(&json!({"release": {"versionFiles": []}}))
                .unwrap()
                .release_notes,
            None
        );
        assert_eq!(
            notes(json!({"mode": "ai", "fallback": "changelog-additions", "audience": "public"}))
                .unwrap()
                .release_notes,
            Some(ReleaseNotes {
                mode: NotesMode::Ai {
                    fallback: NotesSource::ChangelogAdditions,
                    audience: NotesAudience::Public,
                },
                language: NotesLanguage::Ja,
            })
        );
        assert_eq!(
            notes(json!({"mode": "changelog-section", "language": "en"}))
                .unwrap()
                .release_notes,
            Some(ReleaseNotes {
                mode: NotesMode::Changelog(NotesSource::ChangelogSection),
                language: NotesLanguage::En,
            })
        );
    }

    #[test]
    fn release_notes_refuses_missing_and_unknown_values() {
        let notes = |notes: Value| declaration(&json!({"release": {"notes": notes}}));
        // ai の必須欄が無いときは、欠けた欄の名前を報告する。
        for (declared, missing) in [
            (
                json!({"mode": "ai", "audience": "private"}),
                "release.notes.fallback",
            ),
            (
                json!({"mode": "ai", "fallback": "changelog-section"}),
                "release.notes.audience",
            ),
        ] {
            let error = notes(declared.clone()).unwrap_err();
            assert!(error.contains(missing), "{declared}: {error}");
        }
        for declared in [
            json!("ai"),
            json!({}),
            json!({"mode": "summary"}),
            json!({"mode": "ai", "fallback": "ai", "audience": "private"}),
            json!({"mode": "ai", "fallback": "changelog-section", "audience": "internal"}),
            json!({"mode": "changelog-additions", "language": "fr"}),
            json!({"mode": "changelog-additions", "language": ""}),
            json!({"mode": "changelog-additions", "fallback": "changelog-section"}),
            json!({"mode": "changelog-additions", "audience": "private"}),
            // model 名・鍵の参照・辞書は宣言に書かせない。
            json!({"mode": "changelog-additions", "model": "claude-haiku"}),
            json!({"mode": "ai", "fallback": "changelog-section", "audience": "private", "anthropic_api_key_ref": "op://x"}),
        ] {
            assert!(notes(declared.clone()).is_err(), "{declared}");
        }
    }
}
