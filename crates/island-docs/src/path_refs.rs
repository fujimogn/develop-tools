//! 本文の path と `bin/` のコマンドの実在の照合。
//!
//! 今の文書の code span と fence の語のうち、repo の path の形をした物を tracked の snapshot に
//! 照合する。手書きの台帳は持たず、何を path とみなすかも snapshot から決める:
//!
//! - 語の最初の区切りが、元文書の dir かその祖先（repo root を含む）の直下にある tracked の dir の
//!   名前に当たるときだけ path とみなす（`docs/…`、`tools/…`、crate の中の `src/…` など）。
//!   どの祖先にも当たらない語（他 repo だけにある dir、`~`・`/` で始まる path、URL）は見ない。
//! - path とみなした語は、その祖先のどれかの下に tracked の file か dir があれば通す。
//! - `bin/<名前>` は tracked の file の他に、tracked の Cargo.toml が宣言する bin target
//!   （`bin/install-tools` が入れる道具）の名前でも通す。
//! - `~/Develop/<この repo>/…` はこの repo の root からの path として照合する。
//! - placeholder・glob（`<id>`、`*`、`$X`、`{a,b}`、`...`）を含む語は見ない。
//! - 当時の記録は Bun 実行例と同じ範囲（[`crate::constants::is_retired_historical`] など）を外す。
//! - 行に `<!-- path-ok: 理由 -->` があればその行は見ない（退役語の `retired-ok` と同じ書き方）。

use std::collections::BTreeSet;

use crate::check::{Input, external_repo_context};
use crate::constants::{
    CHANGELOG_PATH, PATH_REFERENCE_SKIPPED_DIRS, PATH_SUPPRESSION_PREFIX,
    SCRIPT_REFERENCE_HISTORICAL_EXTRA, TODO_PATH, is_link_source, is_record_dir_name,
    is_retired_historical, matches_prefix,
};
use crate::markdown::{FenceLine, code_spans, fence_lines};
use crate::rules::{Rule, RuleFinding};

/// Cargo の manifest か（bin target の名前を読む）。
pub fn is_cargo_manifest(path: &str) -> bool {
    path == "Cargo.toml" || path.ends_with("/Cargo.toml")
}

/// 照合する Markdown か。Bun 実行例と同じく当時の記録・写した参照・子 repo の雛形（`templates/`）を
/// 外し、さらに次を外す: どの深さでも記録 directory（scope 表の `indexRecordDirs` と
/// [`PATH_REFERENCE_SKIPPED_DIRS`]。`change-plans` のように `-` の後ろの語でも当たる）の下にある文書、
/// CHANGELOG、TODO（これから作る path を書く）、OpenSpec（他 repo の契約と例を書く）。
fn in_scope(repo: Option<&str>, path: &str) -> bool {
    let (dirs, name) = path.rsplit_once('/').unwrap_or(("", path));
    is_link_source(repo, path)
        && !is_retired_historical(repo, path)
        && !matches_prefix(SCRIPT_REFERENCE_HISTORICAL_EXTRA, repo, path)
        && !path.starts_with("templates/")
        && name != CHANGELOG_PATH
        && path != TODO_PATH
        && !path.starts_with("openspec/")
        && !dirs.split('/').any(|dir| {
            let name = dir.rsplit_once('-').map_or(dir, |(_, last)| last);
            is_record_dir_name(dir)
                || is_record_dir_name(name)
                || PATH_REFERENCE_SKIPPED_DIRS.contains(&dir)
                || PATH_REFERENCE_SKIPPED_DIRS.contains(&name)
        })
}

fn is_suppressed(line: &str) -> bool {
    line.split_once(PATH_SUPPRESSION_PREFIX)
        .and_then(|(_, rest)| rest.split_once("-->"))
        .is_some_and(|(reason, _)| !reason.trim().is_empty())
}

/// tracked の Cargo.toml が宣言する bin target の名前（`[[bin]]` と、autobins の
/// `src/main.rs`・`src/bin/*.rs`・`src/bin/*/main.rs`）。
fn cargo_bins(input: &Input) -> BTreeSet<String> {
    let mut bins = BTreeSet::new();
    for (path, bytes) in input.data.iter().filter(|(p, _)| is_cargo_manifest(p)) {
        let Some(manifest) = std::str::from_utf8(bytes)
            .ok()
            .and_then(|text| text.parse::<toml::Table>().ok())
        else {
            continue;
        };
        let dir = path.strip_suffix("Cargo.toml").unwrap_or_default();
        for bin in manifest
            .get("bin")
            .and_then(toml::Value::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(name) = bin.get("name").and_then(toml::Value::as_str) {
                bins.insert(name.to_owned());
            }
        }
        let Some(package) = manifest.get("package") else {
            continue;
        };
        if package.get("autobins").and_then(toml::Value::as_bool) == Some(false) {
            continue;
        }
        if let Some(name) = package.get("name").and_then(toml::Value::as_str)
            && input.snapshot.exists(&format!("{dir}src/main.rs"))
        {
            bins.insert(name.to_owned());
        }
        let bin_dir = format!("{dir}src/bin/");
        for file in input.snapshot.files() {
            let Some(rest) = file.strip_prefix(&bin_dir) else {
                continue;
            };
            let name = rest
                .strip_suffix("/main.rs")
                .filter(|name| !name.contains('/'))
                .or_else(|| rest.strip_suffix(".rs").filter(|name| !name.contains('/')));
            if let Some(name) = name {
                bins.insert(name.to_owned());
            }
        }
    }
    bins
}

/// 本文を照合する fence の info string（実行例）。
const SHELL_FENCES: &[&str] = &["", "sh", "bash", "zsh", "shell", "console", "fish"];

/// 空白の他に語を区切る全角の記号（path に使わない）。
const WORD_BREAKS: &[char] = &['（', '）', '「', '」', '、', '。', '，', '：'];

/// 語を repo の path の候補へ整える。path の形でなければ `None`。
fn normalize<'a>(word: &'a str, self_prefix: Option<&str>) -> Option<&'a str> {
    let mut word = word.trim_start_matches(['"', '\'', '(', '[', '（', '「']);
    // `--flag=path` は値だけを見る。
    if word.starts_with('-') {
        word = word.split_once('=')?.1;
    }
    let mut word = word.trim_end_matches([
        '"', '\'', ')', ']', ',', ';', '.', ':', '。', '、', '）', '」',
    ]);
    if let Some(rest) = self_prefix.and_then(|prefix| word.strip_prefix(prefix)) {
        word = rest;
    }
    word = word.strip_prefix("./").unwrap_or(word);
    // 行番号（`a.rs:12`、`a.rs:12-20`、`a.rs:12–20,30`）と fragment を外す。
    if let Some((path, suffix)) = word.split_once(':')
        && suffix.starts_with(|c: char| c.is_ascii_digit())
        && suffix
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '-' | '–' | ','))
    {
        word = path;
    }
    word = word.split_once('#').map_or(word, |(path, _)| path);
    let word = word.trim_end_matches('/');
    let placeholder = word.contains(['<', '>', '*', '$', '{', '}', '?', '|', '\\', '…', '@', '%'])
        || word.contains("...")
        || word.contains("://");
    let path_like = word.contains('/')
        && !word.starts_with(['/', '~', '-', '.'])
        && word.split('/').all(|part| !part.is_empty() && part != "..");
    // `.config/…`・`.claude/…` のように `.` で始まる dir は通す（`./` と `../` は上で外すか拒む）。
    let dot_dir = word.starts_with('.')
        && !word.starts_with("..")
        && word.contains('/')
        && word.split('/').all(|part| !part.is_empty() && part != "..");
    (!placeholder && (path_like || dot_dir) && !word.contains(char::is_whitespace)).then_some(word)
}

/// 元文書の dir とその祖先（最後は repo root の `""`）。
fn ancestors(source: &str) -> Vec<&str> {
    let mut dirs = Vec::new();
    let mut dir = source.rsplit_once('/').map_or("", |(dir, _)| dir);
    loop {
        dirs.push(dir);
        if dir.is_empty() {
            return dirs;
        }
        dir = dir.rsplit_once('/').map_or("", |(parent, _)| parent);
    }
}

fn join(dir: &str, path: &str) -> String {
    if dir.is_empty() {
        path.to_owned()
    } else {
        format!("{dir}/{path}")
    }
}

/// `0008` のような番号だけの要素か（`docs/adr/0008` を `0008-*.md` の略記として通す）。
fn is_number(part: &str) -> bool {
    !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit())
}

/// 語の照合結果。`None` は path とみなさない語。`dirs` は元文書の [`ancestors`]。
fn resolve(input: &Input, bins: &BTreeSet<String>, dirs: &[&str], path: &str) -> Option<Resolved> {
    let first = path.split('/').next()?;
    let candidates: Vec<String> = dirs
        .iter()
        .filter(|dir| input.snapshot.is_dir(&join(dir, first)))
        .map(|dir| join(dir, path))
        .collect();
    if candidates.is_empty() {
        return None;
    }
    let found = candidates.iter().any(|path| {
        input.snapshot.exists(path)
            || (path.rsplit('/').next().is_some_and(is_number)
                && input.snapshot.has_prefixed(&format!("{path}-")))
    }) || path
        .strip_prefix("bin/")
        .is_some_and(|name| !name.contains('/') && bins.contains(name));
    Some(Resolved { found, candidates })
}

struct Resolved {
    found: bool,
    candidates: Vec<String>,
}

/// 見つからなかった参照 1 件。`finding.related` は照合した path（git の ignore の照合と `--staged` の
/// 絞り込みに使う）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathReference {
    pub finding: RuleFinding,
    /// 差分が参照先を消したとき error にしてよいか。撤去・否定を説明する行と、git の ignore を
    /// 判定できなかった参照は warning に留める。
    pub may_fail: bool,
}

/// 同じ行にあれば、その行は撤去・否定・旧名を説明しているとみなす語。差分が消した path を指していても
/// warning に留める（報告はする）。
const REMOVAL_CONTEXT: &[&str] = &[
    "作らない",
    "置かない",
    "消した",
    "削除",
    "撤去",
    "廃止",
    "退役",
    "旧",
];

fn explains_removal(line: &str) -> bool {
    REMOVAL_CONTEXT.iter().any(|word| line.contains(word))
}

/// tracked に見つからなかった参照。git の ignore はまだ外していない（[`without_ignored`]）。
pub fn scan(input: &Input) -> Vec<PathReference> {
    let repo = input.repo.as_deref();
    let self_prefix = repo
        .and_then(|repo| repo.rsplit_once('/'))
        .map(|(_, name)| format!("~/Develop/{name}/"));
    let bins = cargo_bins(input);
    let mut misses = Vec::new();
    for (source, text) in input.snapshot.markdown() {
        let (true, Ok(text)) = (in_scope(repo, source), text) else {
            continue;
        };
        let dirs = ancestors(source);
        let lines: Vec<&str> = text.lines().collect();
        let fences = fence_lines(&lines);
        for (index, (line, fence)) in lines.iter().zip(fences).enumerate() {
            if is_suppressed(line) {
                continue;
            }
            // 同じ行の同じ path は 1 回だけ報告する（印は行ごとに付けるので、行ごとに数える）。
            let mut reported = BTreeSet::new();
            // fence は実行例（info string が無いか shell）だけを見る。出力・一覧・設定の例は見ない。
            let spans: Vec<(usize, &str)> = match fence {
                FenceLine::Outside => code_spans(line),
                FenceLine::Inside(info) if SHELL_FENCES.contains(&info) => vec![(0, *line)],
                FenceLine::Inside(_) | FenceLine::Marker => continue,
            };
            for (offset, span) in spans {
                if external_repo_context(&line[..offset]) {
                    continue;
                }
                for word in span
                    .split(|c: char| c.is_whitespace() || WORD_BREAKS.contains(&c))
                    .filter(|word| word.contains('/'))
                {
                    let Some(path) = normalize(word, self_prefix.as_deref()) else {
                        continue;
                    };
                    let Some(mut resolved) = resolve(input, &bins, &dirs, path) else {
                        continue;
                    };
                    // 和文が続けて書かれた語（`home/.Brewfileの内容`）は、見つからなければ ASCII の
                    // 部分を path として照合し直す。
                    let mut path = path;
                    if !resolved.found
                        && let Some(at) = path.find(|c: char| !c.is_ascii())
                        && let Some(prefix) = normalize(&path[..at], None)
                        && let Some(prefix_resolved) = resolve(input, &bins, &dirs, prefix)
                    {
                        path = prefix;
                        resolved = prefix_resolved;
                    }
                    if !resolved.found && reported.insert(path.to_owned()) {
                        misses.push(PathReference {
                            finding: miss(source, index + 1, path, &resolved.candidates),
                            may_fail: !explains_removal(line),
                        });
                    }
                }
            }
        }
    }
    misses
}

fn miss(source: &str, line: usize, path: &str, candidates: &[String]) -> RuleFinding {
    let message = if path.starts_with("bin/") {
        format!(
            "本文の path が tracked にも Cargo の bin target にもありません（撤去の説明・例・他 repo の path なら行末に <!-- path-ok: 理由 -->） -> {path}"
        )
    } else {
        format!(
            "本文の path が tracked にありません（撤去の説明・例・他 repo の path なら行末に <!-- path-ok: 理由 -->） -> {path}"
        )
    };
    RuleFinding::new(Rule::PathReference, source, message)
        .at(line)
        .related(candidates.iter().map(String::as_str))
}

/// git の ignore を問い合わせる path（照合した path と、その dir としての形）。
pub fn ignore_queries(references: &[PathReference]) -> BTreeSet<String> {
    references
        .iter()
        .flat_map(|reference| &reference.finding.related)
        .flat_map(|path| [format!("{path}/"), path.clone()])
        .collect()
}

/// git が ignore する path（生成物・手元だけの file）を指す参照を外す。`ignored` が `None`（git が
/// 判定できなかった）なら外さず、どれも warning に留める。
pub fn without_ignored(
    mut references: Vec<PathReference>,
    ignored: Option<&BTreeSet<String>>,
) -> Vec<PathReference> {
    match ignored {
        Some(ignored) => references.retain(|reference| {
            !reference
                .finding
                .related
                .iter()
                .any(|path| ignored.contains(path) || ignored.contains(&format!("{path}/")))
        }),
        None => {
            for reference in &mut references {
                reference.may_fail = false;
            }
        }
    }
    references
}

/// [`crate::check::run`] が ignore を外して入れた結果。無ければ（git の無い入力）ここで照合する。
pub fn check(input: &Input) -> Vec<PathReference> {
    input.path_references.clone().unwrap_or_else(|| scan(input))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn findings_ignoring(
        repo: Option<&str>,
        files: &[(&str, &str)],
        paths: &[&str],
        ignored: &[&str],
    ) -> Vec<String> {
        let mut input = Input {
            repo: repo.map(str::to_owned),
            ..Input::default()
        };
        for (path, text) in files {
            if is_cargo_manifest(path) {
                input.snapshot.add_path(path);
                input
                    .data
                    .insert((*path).to_owned(), text.as_bytes().to_vec());
            } else {
                input.snapshot.add_markdown(path, text.as_bytes().to_vec());
            }
        }
        for path in paths {
            input.snapshot.add_path(path);
        }
        let ignored = ignored.iter().map(|path| (*path).to_owned()).collect();
        without_ignored(check(&input), Some(&ignored))
            .iter()
            .map(|reference| reference.finding.to_string().replace(HINT, ""))
            .collect()
    }

    fn findings(repo: Option<&str>, files: &[(&str, &str)], paths: &[&str]) -> Vec<String> {
        findings_ignoring(repo, files, paths, &[])
    }

    const HINT: &str = "（撤去の説明・例・他 repo の path なら行末に <!-- path-ok: 理由 -->）";

    const TRACKED: &[&str] = &[
        "bin/install-tools",
        "docs/guide.md",
        "tools/a/Cargo.toml",
        "tools/a/src/main.rs",
        "tools/a/src/bin/extra_tool.rs",
        "infra/src/registry/load.ts",
        ".config/lefthook.yml",
        "docs/adr/0008-iac.md",
        "docs/release-notes.md",
    ];

    #[test]
    fn missing_paths_and_bins_in_code_spans_and_fences_are_reported() {
        let files = [(
            "docs/guide.md",
            "`bin/install-tools` と `bin/gone-tool --yes` を使う。\n\
             正本は `docs/guide.md#a` と `docs/removed.md:12`。\n\
             ```sh\n~/Develop/example/bin/vanished --check\n```\n\
             `.config/lefthook.yml`、`.config/old.yml`\n\
             `.config/lefthook.yml:12–20,31` と `docs/adr/0008`、`docs/guide.mdの手順` と `docs/old.mdの手順`\n",
        )];
        assert_eq!(
            findings(Some("owner/example"), &files, TRACKED),
            [
                "docs/guide.md:1: [path] 本文の path が tracked にも Cargo の bin target にもありません -> bin/gone-tool",
                "docs/guide.md:2: [path] 本文の path が tracked にありません -> docs/removed.md",
                "docs/guide.md:4: [path] 本文の path が tracked にも Cargo の bin target にもありません -> bin/vanished",
                "docs/guide.md:6: [path] 本文の path が tracked にありません -> .config/old.yml",
                "docs/guide.md:7: [path] 本文の path が tracked にありません -> docs/old.md",
            ]
        );
    }

    /// 出力・一覧・設定の例の fence と、他の repo の話だと明示した後ろの path は見ない。同じ path も行ごとに報告する。
    #[test]
    fn listings_and_other_repo_contexts_are_ignored() {
        let files = [(
            "docs/guide.md",
            "```text\ndocs/listed-elsewhere.md\n```\n\
             ```bash\ncat docs/gone.md\n```\n\
             `docs/gone.md` は子 repo の `docs/child-only.md` と同じ。\n",
        )];
        assert_eq!(
            findings(None, &files, TRACKED),
            [
                "docs/guide.md:5: [path] 本文の path が tracked にありません -> docs/gone.md",
                "docs/guide.md:7: [path] 本文の path が tracked にありません -> docs/gone.md",
            ]
        );
    }

    /// git が ignore する path（生成物・手元だけの file）は報告しない。dir の形（`x/`）でも当たる。
    #[test]
    fn ignored_paths_are_not_reported() {
        let files = [(
            "docs/guide.md",
            "`tools/target/debug/x` `tools/target` `.config/local.json` `.config/gone.json`\n",
        )];
        assert_eq!(
            findings_ignoring(
                None,
                &files,
                TRACKED,
                &[
                    "tools/target/debug/x",
                    "tools/target/",
                    ".config/local.json"
                ]
            ),
            ["docs/guide.md:1: [path] 本文の path が tracked にありません -> .config/gone.json"]
        );
    }

    #[test]
    fn cargo_bin_targets_count_as_installed_commands() {
        let manifest = "[package]\nname = \"tool-a\"\n\n[[bin]]\nname = \"declared-tool\"\npath = \"src/x.rs\"\n";
        let files = [
            ("tools/a/Cargo.toml", manifest),
            (
                "docs/guide.md",
                "`bin/tool-a` `bin/declared-tool` `bin/extra_tool` `bin/not-a-bin`\n",
            ),
        ];
        assert_eq!(
            findings(None, &files, TRACKED),
            [
                "docs/guide.md:1: [path] 本文の path が tracked にも Cargo の bin target にもありません -> bin/not-a-bin"
            ]
        );
        // autobins = false なら src/main.rs と src/bin/ から名前を作らない。
        let manifest = "[package]\nname = \"tool-a\"\nautobins = false\n";
        let files = [
            ("tools/a/Cargo.toml", manifest),
            ("docs/guide.md", "`bin/tool-a`\n"),
        ];
        assert_eq!(findings(None, &files, TRACKED).len(), 1);
    }

    #[test]
    fn words_that_are_not_paths_of_this_repo_are_ignored() {
        let files = [(
            "docs/guide.md",
            "`~/Develop/other/docs/x.md` `/usr/local/bin/x` `https://example.com/docs/x`\n\
             `docs/<name>.md` `docs/*.md` `tools/$NAME/x` `docs/{a,b}.md` `docs/.../x.md`\n\
             `src/only-in-another-repo.rs` `apps/web/x.ts` `../docs/up.md` `docs/../x.md`\n\
             `bin/gone` <!-- path-ok: 撤去の説明 -->\n\
             `bin/gone` <!-- path-ok: -->\n",
        )];
        assert_eq!(
            findings(Some("owner/example"), &files, TRACKED),
            [
                "docs/guide.md:5: [path] 本文の path が tracked にも Cargo の bin target にもありません -> bin/gone"
            ]
        );
    }

    /// 番号だけの要素は `<番号>-` で始まる tracked の略記として通すが、名前の途中までは通さない。
    #[test]
    fn only_numbers_abbreviate_a_tracked_name() {
        let files = [("docs/guide.md", "`docs/adr/0008` `docs/release`\n")];
        assert_eq!(
            findings(None, &files, TRACKED),
            ["docs/guide.md:1: [path] 本文の path が tracked にありません -> docs/release"]
        );
    }

    /// 撤去・否定を説明する行も報告するが、差分で error にしてよい参照からは外す。
    #[test]
    fn lines_explaining_a_removal_are_reported_without_failing() {
        let mut input = Input::default();
        input.snapshot.add_markdown(
            "docs/guide.md",
            "`docs/archive/` は作らない。\n`docs/gone.md` を読む。\n"
                .as_bytes()
                .to_vec(),
        );
        for path in TRACKED {
            input.snapshot.add_path(path);
        }
        let found: Vec<(usize, bool)> = check(&input)
            .iter()
            .map(|reference| (reference.finding.line.unwrap(), reference.may_fail))
            .collect();
        assert_eq!(found, [(1, false), (2, true)]);
        // git が ignore を判定できないときは外さず、どれも error にしない。
        assert!(
            without_ignored(check(&input), None)
                .iter()
                .all(|reference| !reference.may_fail)
        );
    }

    /// crate や sub-project の中の文書は、その dir からの相対 path も通す。
    #[test]
    fn paths_resolve_against_the_source_directory_and_its_ancestors() {
        let files = [(
            "infra/docs/troubleshooting.md",
            "`src/registry/load.ts` `src/registry/merge.ts` `docs/guide.md`\n",
        )];
        assert_eq!(
            findings(None, &files, TRACKED),
            [
                "infra/docs/troubleshooting.md:1: [path] 本文の path が tracked にありません -> src/registry/merge.ts"
            ]
        );
    }

    #[test]
    fn records_plans_and_fixtures_are_not_checked() {
        let files = [
            ("docs/adr/0001-x.md", "`docs/removed.md`\n"),
            ("CHANGELOG.md", "`docs/removed.md`\n"),
            ("packages/cli/CHANGELOG.md", "`docs/removed.md`\n"),
            ("TODO.md", "`docs/removed.md`\n"),
            ("openspec/changes/a/tasks.md", "`docs/removed.md`\n"),
            ("openspec/specs/a/spec.md", "`docs/removed.md`\n"),
            ("infra/docs/plans/x.md", "`docs/removed.md`\n"),
            ("infra/docs/design/x.md", "`docs/removed.md`\n"),
            ("infra/change-plans/x.md", "`docs/removed.md`\n"),
            ("home/docs/adr/0001-x.md", "`docs/removed.md`\n"),
            (
                "packages/cli/tests/fixtures/a/README.md",
                "`docs/removed.md`\n",
            ),
            ("templates/x/README.md", "`docs/removed.md`\n"),
            ("README.md", "`docs/removed.md`\n"),
        ];
        assert_eq!(
            findings(None, &files, TRACKED),
            ["README.md:1: [path] 本文の path が tracked にありません -> docs/removed.md"]
        );
    }
}
