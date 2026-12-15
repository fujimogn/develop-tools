//! 共通の TODO.md / CHANGELOG.md の形式（`docs/develop-docs.md`、spec `island-docs-standard`）。
//!
//! 判定の実装はここ 1 か所で、`develop-health` の `check-staged-docs`（pre-commit）と
//! `develop-docs-check`（[`check`]）が同じ関数を呼ぶ。容量上限の値は [`crate::constants`] の表。
//! TODO.md の見出しの語彙と順（[`todo_headings`]、2026-09-30 決定）は `check-staged-docs` と
//! `develop-docs-check` の両方が使う。移設元の `check-docs` の `records.rs` から移した項目の形（取り消し線・
//! 太字の名前・親のない子項目）は [`todo_layout`] に分けて、`develop-docs-check` だけが使う（design §5.5）。

use std::str;

use develop_core::develop_tools_manifest::{ChangelogFormat, NotesLanguage};
use develop_core::public_changelog::PublicChangelog;

use crate::check::Input;
use crate::constants::{
    CHANGELOG_MAX_BYTES, CHANGELOG_PATH, TODO_MAX_BYTES, TODO_PATH, TODO_SECTIONS,
};
use crate::markdown::fence_mask;
use crate::rules::{Rule, RuleFinding};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FindingKind {
    Error,
    Warning,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub kind: FindingKind,
    pub line: Option<usize>,
    pub message: String,
}

pub const CHANGELOG_ITEM_WARNING_BYTES: usize = 500;

fn item_body_bytes(lines: &[&str], start: usize, end: usize) -> usize {
    let mut item_end = end;
    while item_end > start && lines[item_end - 1].trim_end_matches('\r').is_empty() {
        item_end -= 1;
    }
    lines[start..item_end]
        .iter()
        .enumerate()
        .map(|(offset, line)| {
            let body = if offset == item_end - start - 1 {
                line.trim_end_matches('\r')
            } else {
                line
            };
            body.len() + usize::from(offset > 0)
        })
        .sum()
}

pub fn inspect_todo(content: &[u8]) -> Vec<Finding> {
    inspect_todo_with_layout_kind(content, FindingKind::Error)
}

pub fn inspect_staged_todo(content: &[u8]) -> Vec<Finding> {
    inspect_todo_with_layout_kind(content, FindingKind::Warning)
}

fn inspect_todo_with_layout_kind(content: &[u8], layout_kind: FindingKind) -> Vec<Finding> {
    let Ok(text) = str::from_utf8(content) else {
        return vec![finding(
            FindingKind::Error,
            None,
            "文書が UTF-8 ではありません",
        )];
    };

    let mut findings = Vec::new();
    if content.len() > TODO_MAX_BYTES {
        findings.push(finding(
            layout_kind,
            None,
            format!(
                "TODO.md が上限 {TODO_MAX_BYTES} bytes を超えています: {} bytes",
                content.len()
            ),
        ));
    }
    findings.extend(todo_format(text).into_iter().map(|mut finding| {
        finding.kind = layout_kind;
        finding
    }));
    findings.extend(
        todo_headings(text)
            .into_iter()
            .map(|(line, message)| finding(layout_kind, Some(line), message)),
    );
    findings.sort_by_key(|finding| finding.line);
    findings
}

/// TODO.md の形式（容量上限は含めない）。`- [x]` は error。
pub fn todo_format(text: &str) -> Vec<Finding> {
    let mut findings = Vec::new();
    for (index, line) in text.split('\n').enumerate() {
        let line_number = index + 1;
        let trimmed = line.trim_start_matches([' ', '\t']);
        if trimmed.starts_with("- [x]") || trimmed.starts_with("- [X]") {
            findings.push(finding(
                FindingKind::Error,
                Some(line_number),
                "TODO.md に完了済みの - [x] 項目を残せません（未完了だけを置いてください）",
            ));
        }
    }
    findings
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ChangelogStyle {
    #[default]
    Parenthesized,
    Stamped,
    ParenthesizedEn,
    StampedEn,
    KeepAChangelog,
    GitLog(NotesLanguage),
    /// 旧形式の比較試験用。宣言からは選ばない。
    Compact,
}

impl ChangelogStyle {
    pub fn from_format(
        format: ChangelogFormat,
        enabled: bool,
        language: NotesLanguage,
        git_log: bool,
    ) -> Self {
        if git_log {
            return Self::GitLog(language);
        }
        match format {
            ChangelogFormat::Monthly => Self::from_language(enabled, language),
            ChangelogFormat::KeepAChangelog => Self::KeepAChangelog,
        }
    }

    pub fn format(self) -> ChangelogFormat {
        match self {
            Self::KeepAChangelog => ChangelogFormat::KeepAChangelog,
            _ => ChangelogFormat::Monthly,
        }
    }

    pub fn from_language(enabled: bool, language: NotesLanguage) -> Self {
        match (enabled, language) {
            (false, NotesLanguage::Ja) => Self::Parenthesized,
            (true, NotesLanguage::Ja) => Self::Stamped,
            (false, NotesLanguage::En) => Self::ParenthesizedEn,
            (true, NotesLanguage::En) => Self::StampedEn,
        }
    }

    pub fn language(self) -> NotesLanguage {
        match self {
            Self::ParenthesizedEn | Self::StampedEn | Self::KeepAChangelog => NotesLanguage::En,
            Self::GitLog(language) => language,
            _ => NotesLanguage::Ja,
        }
    }

    pub fn is_stamped(self) -> bool {
        matches!(self, Self::Stamped | Self::StampedEn)
    }

    pub fn from_stamp(enabled: bool) -> Self {
        if enabled {
            Self::Stamped
        } else {
            Self::Parenthesized
        }
    }
}

pub fn inspect_changelog(content: &[u8]) -> Vec<Finding> {
    inspect_changelog_with_style(content, ChangelogStyle::Parenthesized)
}

pub fn inspect_changelog_with_style(content: &[u8], style: ChangelogStyle) -> Vec<Finding> {
    inspect_changelog_with_layout_kind(content, style, FindingKind::Error)
}

pub fn inspect_staged_changelog(content: &[u8], style: ChangelogStyle) -> Vec<Finding> {
    inspect_changelog_with_layout_kind(content, style, FindingKind::Warning)
}

fn inspect_changelog_with_layout_kind(
    content: &[u8],
    style: ChangelogStyle,
    layout_kind: FindingKind,
) -> Vec<Finding> {
    let Ok(text) = str::from_utf8(content) else {
        return vec![finding(
            FindingKind::Error,
            None,
            "文書が UTF-8 ではありません",
        )];
    };

    let mut findings = Vec::new();
    if content.len() > CHANGELOG_MAX_BYTES {
        let message = match style {
            ChangelogStyle::KeepAChangelog => format!(
                "CHANGELOG.md exceeds {CHANGELOG_MAX_BYTES} bytes: {} bytes. Shorten the public changelog.",
                content.len()
            ),
            _ => format!(
                "CHANGELOG.md が上限 {CHANGELOG_MAX_BYTES} bytes を超えています: {} bytes。archive-changelog を実行してください",
                content.len()
            ),
        };
        findings.push(finding(layout_kind, None, message));
    }

    findings.extend(changelog_format_with_layout_kind(text, style, layout_kind));
    findings
}

/// CHANGELOG.md の形式（容量上限は含めない）。
pub fn changelog_format(text: &str) -> Vec<Finding> {
    changelog_format_with_style(text, ChangelogStyle::Parenthesized)
}

/// 成果項目の先頭行末尾だけを任意commit linkとして解析し、Gitには触れない。
/// fence内のトップレベル風の行を項目境界にしない。
pub fn changelog_commit_links(
    text: &str,
) -> Vec<(
    usize,
    Result<
        develop_core::changelog_commit_link::CommitLink<'_>,
        develop_core::changelog_commit_link::MalformedCommitLink,
    >,
)> {
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let plain: Vec<&str> = lines
        .iter()
        .map(|line| line.trim_end_matches(['\r', '\n']))
        .collect();
    let fenced = fence_mask(&plain);
    let mut start = None;
    let mut offset = 0;
    let mut links = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        let item = !fenced[index] && line.starts_with("- ");
        let boundary = item || (!fenced[index] && line.starts_with('#'));
        if boundary && let Some((line_number, byte)) = start.take() {
            match develop_core::changelog_commit_link::parse(&text[byte..offset]) {
                Ok(None) => {}
                result => links.push((line_number, result.map(Option::unwrap))),
            }
        }
        if item {
            start = Some((index + 1, offset));
        }
        offset += line.len();
    }
    if let Some((line_number, byte)) = start {
        match develop_core::changelog_commit_link::parse(&text[byte..]) {
            Ok(None) => {}
            result => links.push((line_number, result.map(Option::unwrap))),
        }
    }
    links
}

pub fn changelog_format_with_style(text: &str, style: ChangelogStyle) -> Vec<Finding> {
    changelog_format_with_layout_kind(text, style, FindingKind::Error)
}

fn changelog_format_with_layout_kind(
    text: &str,
    style: ChangelogStyle,
    layout_kind: FindingKind,
) -> Vec<Finding> {
    let mut findings = Vec::new();
    let lines = text.split('\n').collect::<Vec<_>>();
    if !lines
        .first()
        .is_some_and(|line| line.trim_end_matches('\r').starts_with("# Changelog"))
    {
        findings.push(finding(
            layout_kind,
            Some(1),
            "CHANGELOG.md の1行目は # Changelog で始めてください",
        ));
    }

    if style == ChangelogStyle::KeepAChangelog {
        if let Err(message) = PublicChangelog::parse(text) {
            findings.push(finding(FindingKind::Error, None, message));
        }
        findings.extend(commit_link_format_findings(text));
        return findings;
    }

    let fenced = fence_mask(&lines);
    let first_heading = lines
        .iter()
        .enumerate()
        .position(|(index, line)| !fenced[index] && is_month_heading(line));
    if let Some(index) = first_heading {
        let has_history_note = lines[..index].iter().any(|line| {
            let normalized = line.trim().to_ascii_lowercase();
            normalized.starts_with('>')
                && normalized.contains("git")
                && (line.contains("履歴") || normalized.contains("history"))
        });
        if !has_history_note {
            findings.push(finding(
                layout_kind,
                Some(index + 1),
                "最初の月見出しより前に、古い分を git 履歴に任せる注記が必要です",
            ));
        }
    } else {
        findings.push(finding(
            layout_kind,
            None,
            "CHANGELOG.md に ## YYYY-MM の月見出しがありません",
        ));
    }

    let mut current_month = None;
    let mut previous_month = None;
    let mut previous_date: Option<String> = None;
    let mut current_version = None;
    let mut item_indices = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        let line_number = index + 1;
        if fenced[index] {
            continue;
        }
        if let Some((version, date)) = develop_core::changelog_title::parse_version_heading(line) {
            if current_month.as_deref() != date.get(..7) {
                findings.push(finding(
                    FindingKind::Error,
                    Some(line_number),
                    "版小節の日付の年月が月見出しと一致しません",
                ));
            }
            current_version = Some((version, date));
            previous_date = None;
            continue;
        }
        if line.starts_with("##") {
            current_version = None;
            match parse_month_heading(line) {
                Some(month) => {
                    if let Some(previous) = previous_month.as_deref() {
                        if previous < month.as_str() {
                            findings.push(finding(
                                layout_kind,
                                Some(line_number),
                                "CHANGELOG.md の月見出しは新しい月から並べてください",
                            ));
                        }
                    }
                    previous_month = Some(month.clone());
                    current_month = Some(month);
                    previous_date = None;
                }
                None => findings.push(finding(
                    layout_kind,
                    Some(line_number),
                    "CHANGELOG.md の見出しは ## YYYY-MM だけにしてください",
                )),
            }
            continue;
        }
        if !line.starts_with("- ") {
            continue;
        }
        item_indices.push(index);
        let Some(month) = current_month.as_deref() else {
            findings.push(finding(
                layout_kind,
                Some(line_number),
                "CHANGELOG.md の成果項目は月見出しの下に置いてください",
            ));
            continue;
        };
        if let Some((version, _)) = current_version
            && (style.is_stamped() || matches!(style, ChangelogStyle::GitLog(_)))
            && develop_core::changelog_title::parse_with_language(line, style.language())
                .is_some_and(|item| {
                    item.stamp != develop_core::changelog_title::Stamp::Released(version)
                })
        {
            findings.push(finding(
                FindingKind::Error,
                Some(line_number),
                "項目の印の版が版小節の版と一致しません",
            ));
        }
        let parsed = match style {
            ChangelogStyle::Parenthesized => parse_changelog_item(line),
            ChangelogStyle::ParenthesizedEn => parse_english_dated_item(line),
            ChangelogStyle::GitLog(language) => {
                let dated = match language {
                    NotesLanguage::Ja => parse_changelog_item(line),
                    NotesLanguage::En => parse_english_dated_item(line),
                };
                dated.or_else(|error| {
                    develop_core::changelog_title::parse_with_language(line, language)
                        .map(|item| item.date.to_owned())
                        .ok_or(error)
                })
            }
            ChangelogStyle::Stamped | ChangelogStyle::StampedEn => develop_core::changelog_title::parse_with_language(line, style.language())
                .map(|item| item.date.to_owned())
                .ok_or_else(|| match style {
                    ChangelogStyle::StampedEn => "この repo は release.changelogStamp を宣言しているので - **Title (YYYY-MM-DD/⏳)**: Body か - **Title (YYYY-MM-DD/[tagX.Y.Z](Release URL))**: Body にしてください",
                    _ => "この repo は release.changelogStamp を宣言しているので - **題（YYYY-MM-DD/⏳）**: 要約 か - **題（YYYY-MM-DD/[tagX.Y.Z](Release URL)）**: 要約 にしてください",
                }.to_owned()),
            ChangelogStyle::Compact => develop_core::changelog_title::parse_legacy_compact(line)
                .map(|(date, _)| date.to_owned())
                .ok_or_else(|| "release.changelogStamp の旧い短形項目が不正です".to_owned()),
            ChangelogStyle::KeepAChangelog => unreachable!("public changelog is validated above"),
        };
        match parsed {
            Ok(date) => {
                let invalid_date = if let Some((_, release_date)) = current_version {
                    (date.as_str() > release_date)
                        .then(|| "成果項目の日付が版小節の日付より後になっています".to_owned())
                } else {
                    (date.get(..7) != Some(month))
                        .then(|| format!("成果項目の日付の年月が見出し {month} と一致しません"))
                };
                if let Some(message) = invalid_date {
                    let kind = if current_version.is_some() || style.is_stamped() {
                        FindingKind::Error
                    } else {
                        layout_kind
                    };
                    findings.push(finding(kind, Some(line_number), message));
                } else {
                    if previous_date
                        .as_deref()
                        .is_some_and(|previous| previous < date.as_str())
                    {
                        findings.push(finding(
                            layout_kind,
                            Some(line_number),
                            "成果項目は月内で新しい日付から並べてください",
                        ));
                    }
                    previous_date = Some(date);
                }
            }
            Err(message) => {
                let kind = if style.is_stamped() {
                    FindingKind::Error
                } else {
                    layout_kind
                };
                findings.push(finding(kind, Some(line_number), message));
            }
        }
    }

    for (position, index) in item_indices.iter().enumerate() {
        let next_item = item_indices.get(position + 1).copied();
        let next_heading = lines
            .iter()
            .enumerate()
            .skip(*index + 1)
            .take_while(|(line_index, _)| next_item.is_none_or(|next_item| *line_index < next_item))
            .find(|(index, line)| !fenced[*index] && line.starts_with("##"))
            .map(|(index, _)| index);
        let end = next_item
            .into_iter()
            .chain(next_heading)
            .min()
            .unwrap_or(lines.len());
        let bytes = item_body_bytes(&lines, *index, end);
        if bytes > CHANGELOG_ITEM_WARNING_BYTES {
            findings.push(finding(
                FindingKind::Warning,
                Some(index + 1),
                format!(
                    "CHANGELOG.md の項目が warning 目安 {CHANGELOG_ITEM_WARNING_BYTES} bytes を超えています: {bytes} bytes"
                ),
            ));
        }
    }
    findings.extend(commit_link_format_findings(text));
    findings
}

fn commit_link_format_findings(text: &str) -> impl Iterator<Item = Finding> + '_ {
    changelog_commit_links(text).into_iter().filter_map(|(line, link)| {
        link.err().map(|_| finding(FindingKind::Error, Some(line), "commit link の形式が不正です（成果の先頭行の末尾に同じSHAのHTTPS linkを1本だけ置いてください）"))
    })
}

fn finding(kind: FindingKind, line: Option<usize>, message: impl Into<String>) -> Finding {
    Finding {
        kind,
        line,
        message: message.into(),
    }
}

pub fn is_month_heading(line: &str) -> bool {
    line.starts_with("## ") && parse_month_heading(line).is_some()
}

pub fn parse_month_heading(line: &str) -> Option<String> {
    let month = line.strip_prefix("## ")?.trim_end_matches('\r');
    if month.len() != 7
        || month.as_bytes().get(4) != Some(&b'-')
        || !month
            .bytes()
            .enumerate()
            .all(|(index, byte)| index == 4 || byte.is_ascii_digit())
    {
        return None;
    }
    let month_number = month.get(5..7)?.parse::<u8>().ok()?;
    if !(1..=12).contains(&month_number) {
        return None;
    }
    Some(month.to_owned())
}

/// トップレベル成果項目の完了日。形式が正しくなければ `None`。
pub fn changelog_item_date(line: &str) -> Option<String> {
    parse_changelog_item(line)
        .ok()
        .or_else(|| develop_core::changelog_title::parse(line).map(|item| item.date.to_owned()))
        .or_else(|| {
            develop_core::changelog_title::parse_legacy_compact(line)
                .map(|(date, _)| date.to_owned())
        })
        .or_else(|| parse_english_dated_item(line).ok())
        .or_else(|| {
            develop_core::changelog_title::parse_with_language(
                line,
                develop_core::develop_tools_manifest::NotesLanguage::En,
            )
            .map(|item| item.date.to_owned())
        })
}

fn parse_english_dated_item(line: &str) -> Result<String, String> {
    develop_core::changelog_title::parse_dated(
        line,
        develop_core::develop_tools_manifest::NotesLanguage::En,
    )
    .map(str::to_owned)
    .ok_or_else(|| {
        "英語の成果項目は - **Title (YYYY-MM-DD, supplement)**: Body の形にしてください".to_owned()
    })
}

fn parse_changelog_item(line: &str) -> Result<String, String> {
    let Some(rest) = line.strip_prefix("- **") else {
        return Err(
            "CHANGELOG.md のトップレベル項目は - **成果（YYYY-MM-DD）**: 要約 の形にしてください"
                .to_owned(),
        );
    };
    let Some(close) = develop_core::changelog_title::title_closing_marker(rest) else {
        return Err(
            "CHANGELOG.md のトップレベル項目は - **成果（YYYY-MM-DD）**: 要約 の形にしてください"
                .to_owned(),
        );
    };
    let Some(summary) = rest[close + 2..].strip_prefix(':') else {
        return Err(
            "CHANGELOG.md のトップレベル項目は - **成果（YYYY-MM-DD）**: 要約 の形にしてください"
                .to_owned(),
        );
    };
    let title = &rest[..close];
    let summary = summary.trim();
    if summary.is_empty() {
        return Err("CHANGELOG.md の成果項目には要約が必要です".to_owned());
    }
    let Some(open) = title.rfind('（') else {
        return Err("CHANGELOG.md の成果項目に全角括弧の日付がありません".to_owned());
    };
    if !title.ends_with('）') {
        return Err("CHANGELOG.md の成果項目の日付括弧が閉じていません".to_owned());
    }
    let date_and_note = &title[open + '（'.len_utf8()..title.len() - '）'.len_utf8()];
    let date = date_and_note.get(..10).unwrap_or_default();
    if !valid_date(date) || (date_and_note.len() > 10 && !date_and_note[10..].starts_with('、')) {
        return Err(
            "CHANGELOG.md の成果項目の日付は YYYY-MM-DD（任意の補足）にしてください".to_owned(),
        );
    }
    Ok(date.to_owned())
}

pub fn valid_date(date: &str) -> bool {
    develop_core::changelog_title::valid_date(date)
}

/// TODO.md の `##` 見出しの語彙と順（[`TODO_SECTIONS`]）。語彙の外・順番違い・重複を
/// 返す。項目の無い（見出しだけの）セクションは許す（2026-10-09 決定）。fence の中は見ない。`###` 以下は見ない。
pub fn todo_headings(text: &str) -> Vec<(usize, &'static str)> {
    let lines: Vec<&str> = text.lines().collect();
    let mut problems = Vec::new();
    let mut last_section = None;
    for (index, (line, fenced)) in lines.iter().zip(fence_mask(&lines)).enumerate() {
        if fenced {
            continue;
        }
        let Some(name) = line.strip_prefix("## ") else {
            continue;
        };
        let line_number = index + 1;
        match TODO_SECTIONS.iter().position(|section| *section == name.trim()) {
            None => problems.push((
                line_number,
                "TODO.md の見出しは '## 進行中' / '## 次に着手' / '## 待ち' / '## いつか' だけにしてください（分野は項目名の先頭に書く）",
            )),
            Some(position) if last_section.is_some_and(|last| position <= last) => problems.push((
                line_number,
                "TODO.md の見出しは 進行中 → 次に着手 → 待ち → いつか の順に 1 回ずつ置いてください",
            )),
            Some(position) => last_section = Some(position),
        }
    }
    problems.sort_by_key(|(line, _)| *line);
    problems
}

/// TODO.md の項目の形。共通の「未完了だけ・
/// 1 項目 1 完了条件」を、`- [ ] **成果単位の名前**`、取り消し線の禁止、親のない子項目の禁止として
/// 機械で見る。見出しの規則は [`todo_headings`]。fence の中は見ない。
pub fn todo_layout(text: &str) -> Vec<(usize, &'static str)> {
    let lines: Vec<&str> = text.lines().collect();
    let mut problems = todo_headings(text);
    let mut has_parent = false;
    for (index, (line, fenced)) in lines.iter().zip(fence_mask(&lines)).enumerate() {
        if fenced {
            continue;
        }
        let line_number = index + 1;
        if line.starts_with('#') {
            has_parent = false;
        }
        if line.starts_with("- ~~") || line.starts_with("  - ~~") {
            problems.push((
                line_number,
                "取り消し線の項目があります。完了なら CHANGELOG.md へ移してください",
            ));
        } else if line.starts_with("- [ ] **") {
            has_parent = true;
        } else if line.starts_with("- [ ] ") {
            problems.push((
                line_number,
                "項目は '- [ ] **成果単位の名前**' で始めてください",
            ));
        } else if line.starts_with("  - ") && !has_parent {
            problems.push((line_number, "親項目のない子箇条書きです"));
        }
    }
    problems.sort_by_key(|(line, _)| *line);
    problems
}

/// Release URL と commit link の照合。体裁の検査と独立に pre-commit と出荷で使う。
pub fn changelog_reference_findings(input: &Input, text: &str) -> Vec<RuleFinding> {
    let mut findings = Vec::new();
    let path = CHANGELOG_PATH;
    if input.changelog_stamp && input.changelog_format == ChangelogFormat::Monthly {
        let lines: Vec<&str> = text.lines().collect();
        let fenced = fence_mask(&lines);
        for (index, line) in lines.into_iter().enumerate() {
            if fenced[index] {
                continue;
            }
            let Some(parsed) =
                develop_core::changelog_title::parse_with_language(line, input.changelog_language)
            else {
                continue;
            };
            let Some(url) = parsed.release_url else {
                continue;
            };
            let linked_repo = url
                .strip_prefix("https://github.com/")
                .and_then(|path| path.split_once("/releases/tag/").map(|(repo, _)| repo));
            if !matches!((input.repo.as_deref(), linked_repo), (Some(origin), Some(linked)) if origin.eq_ignore_ascii_case(linked))
            {
                findings.push(
                    RuleFinding::new(
                        Rule::Changelog,
                        path,
                        "Release URL の宛先が origin の GitHub repo と一致しません",
                    )
                    .at(index + 1),
                );
            }
        }
    }
    for (line, link) in changelog_commit_links(text) {
        let Ok(link) = link else { continue };
        let linked_repo = format!("{}/{}", link.owner, link.repo);
        let problem = if !input
            .repo
            .as_deref()
            .is_some_and(|origin| origin.eq_ignore_ascii_case(&linked_repo))
        {
            Some("commit link の宛先が origin の GitHub repo と一致しません".to_owned())
        } else {
            match input.changelog_commits.get(link.sha) {
                Some(Ok(_)) => None,
                Some(Err(problem)) => Some(problem.clone()),
                None => Some("commit link の Git 証拠がありません".to_owned()),
            }
        };
        if let Some(problem) = problem {
            findings.push(RuleFinding::new(Rule::Changelog, path, problem).at(line));
        }
    }
    findings
}

/// repo 直下の TODO.md / CHANGELOG.md の形式を検査する（容量上限は [`crate::check`] が表で見る）。
/// CHANGELOG 項目の warning は pre-commit（`check-staged-docs`）で表示する。
pub fn check(input: &Input) -> Vec<RuleFinding> {
    diagnostics(input, FindingKind::Error)
        .into_iter()
        .map(|(_, finding)| finding)
        .collect()
}

pub(crate) fn diagnostics(
    input: &Input,
    layout_kind: FindingKind,
) -> Vec<(FindingKind, RuleFinding)> {
    let mut findings = Vec::new();
    for (path, text) in input.snapshot.markdown() {
        let Ok(text) = text else { continue };
        let (rule, format_findings) = match path {
            TODO_PATH => (Rule::Todo, todo_format(text)),
            CHANGELOG_PATH => (
                Rule::Changelog,
                changelog_format_with_layout_kind(
                    text,
                    ChangelogStyle::from_format(
                        input.changelog_format,
                        input.changelog_stamp,
                        input.changelog_language,
                        input.changelog_from_git_log,
                    ),
                    layout_kind,
                ),
            ),
            _ => continue,
        };
        for finding in format_findings {
            if layout_kind == FindingKind::Error && finding.kind == FindingKind::Warning {
                continue;
            }
            let kind = if rule == Rule::Todo {
                layout_kind
            } else {
                finding.kind
            };
            let mut found = RuleFinding::new(rule, path, finding.message);
            if rule == Rule::Changelog {
                found = found.related([
                    develop_core::develop_tools_manifest::PATH,
                    develop_core::develop_tools_manifest::LEGACY_PATH,
                ]);
            }
            let found = match finding.line {
                Some(line) => found.at(line),
                None => found,
            };
            findings.push((kind, found));
        }
        if rule == Rule::Changelog {
            findings.extend(
                changelog_reference_findings(input, text)
                    .into_iter()
                    .map(|finding| (FindingKind::Error, finding)),
            );
        }
        if rule == Rule::Todo {
            for (line, message) in todo_layout(text) {
                findings.push((
                    layout_kind,
                    RuleFinding::new(Rule::TodoLayout, path, message).at(line),
                ));
            }
        }
    }
    findings.sort_by(|(_, a), (_, b)| (&a.path, a.line).cmp(&(&b.path, b.line)));
    findings
}

#[cfg(test)]
mod tests {
    use super::*;

    fn findings(todo: &str, changelog: &str) -> Vec<String> {
        let mut input = Input::default();
        input
            .snapshot
            .add_markdown(TODO_PATH, todo.as_bytes().to_vec());
        input
            .snapshot
            .add_markdown(CHANGELOG_PATH, changelog.as_bytes().to_vec());
        check(&input).iter().map(ToString::to_string).collect()
    }

    const TODO: &str = "# TODO\n\n## 進行中\n\n- [ ] **項目**。現在地。\n  - 補足\n";
    const CHANGELOG: &str = "# Changelog\n\n> 古い分は git 履歴に任せる。\n\n## 2026-09\n\n- **成果（2026-09-30）**: 要約。\n";

    #[test]
    fn archive_reads_english_dates_without_relaxing_language_specific_validation() {
        for item in [
            "- **Docs (2026-11-05)**: Body",
            "- **Docs (2026-11-05, note)**: Body",
            "- **Docs (2026-11-05/⏳)**: Body",
            "- **Docs (2026-11-05/v1.2.3)**: Body",
            "- **Docs (2026-11-05/[v1.2.3](https://github.com/example/notes/releases/tag/v1.2.3), note)**: Body",
        ] {
            assert_eq!(
                changelog_item_date(item).as_deref(),
                Some("2026-11-05"),
                "{item}"
            );
            let document = format!("# Changelog\n> git history\n\n## 2026-11\n{item}\n");
            assert!(
                inspect_changelog(document.as_bytes())
                    .iter()
                    .any(|finding| finding.kind == FindingKind::Error),
                "{item}"
            );
        }
        for item in [
            "- **Mixed (2026-11-05、note)**: Body",
            "- **Mixed (2026-11-05/⏳）**: Body",
            "- **Docs (2026-02-30)**: Body",
            "- **Docs (2026-11-05/[v1.2.3](https://github.com/example/notes/releases/tag/v1.2.2))**: Body",
            "- **Docs (2026-11-05/⏳)**:",
        ] {
            assert_eq!(changelog_item_date(item), None, "{item}");
        }
    }

    #[test]
    fn body_bold_date_does_not_replace_title_date() {
        let item = "- **題** 2026-11-05/v1.2.3: 本文 **強調（2026-11-04）**: 続き";
        assert_eq!(changelog_item_date(item), Some("2026-11-05".to_owned()));
    }

    #[test]
    fn title_with_nested_bold_and_colon_keeps_its_date() {
        for item in [
            "- **設定を **160 行 → 9 行** に短縮。（2026-06-13）**: 要約。",
            "- **手順を **50 行 → 3 行** に短縮。（2026-06-13）**: 要約。",
            "- **整形を撤去: 設定と依存を整理。（2026-06-13）**: 要約。",
        ] {
            assert_eq!(changelog_item_date(item), Some("2026-06-13".to_owned()));
            let document =
                format!("# Changelog\n\n> 古い分は git 履歴に任せる。\n\n## 2026-06\n{item}\n");
            assert!(inspect_changelog(document.as_bytes()).is_empty(), "{item}");
        }
    }

    #[test]
    fn stamped_declaration_accepts_only_parenthesized_stamps() {
        let document = |item: &str| {
            format!("# Changelog\n\n> 古い分は git 履歴に任せる。\n\n## 2026-11\n{item}\n")
        };
        for item in [
            "- **成果（2026-11-05/⏳、補足）**: 要約",
            "- **成果（2026-11-05/[v1.2.3](https://github.com/owner/repo/releases/tag/v1.2.3)）**: 要約",
            "- **成果（2026-11-05/v1.2.3）**: 要約",
        ] {
            assert!(
                inspect_changelog_with_style(document(item).as_bytes(), ChangelogStyle::Stamped)
                    .is_empty(),
                "{item}"
            );
            assert!(
                !inspect_changelog(document(item).as_bytes()).is_empty(),
                "{item}"
            );
        }
        for item in [
            "- **成果（2026-11-05）**: 要約",
            "- **成果** 2026-11-05 ⏳: 要約",
        ] {
            assert!(
                !inspect_changelog_with_style(document(item).as_bytes(), ChangelogStyle::Stamped)
                    .is_empty(),
                "{item}"
            );
        }
    }

    #[test]
    fn stamped_release_url_must_match_origin() {
        let mut input = Input {
            repo: Some("owner/repo".to_owned()),
            changelog_stamp: true,
            ..Input::default()
        };
        let changelog = "# Changelog\n\n> 古い分は git 履歴に任せる。\n\n## 2026-11\n\n- **成果（2026-11-05/[v1.2.3](https://github.com/other/repo/releases/tag/v1.2.3)）**: 要約\n";
        input
            .snapshot
            .add_markdown(CHANGELOG_PATH, changelog.as_bytes().to_vec());
        assert!(
            check(&input)
                .iter()
                .any(|finding| finding.message.contains("Release URL の宛先"))
        );
        for origin in ["other/repo", "OTHER/REPO", "Other/Repo"] {
            input.repo = Some(origin.to_owned());
            assert!(check(&input).is_empty(), "{origin}");
        }
    }

    #[test]
    fn stamped_release_url_example_inside_fence_is_ignored() {
        let mut input = Input {
            repo: Some("owner/repo".to_owned()),
            changelog_stamp: true,
            ..Input::default()
        };
        let changelog = "# Changelog\n\n> 古い分は git 履歴に任せる。\n\n## 2026-11\n\n- **成果（2026-11-05/⏳）**: 要約\n\n```markdown\n- **例（2026-11-05/[v1.2.3](https://github.com/other/repo/releases/tag/v1.2.3)）**: 要約\n```\n";
        input
            .snapshot
            .add_markdown(CHANGELOG_PATH, changelog.as_bytes().to_vec());
        assert!(check(&input).is_empty());
    }

    #[test]
    fn compact_changelog_enforces_declared_shape_and_existing_order_rules() {
        let document = |items: &str| {
            format!("# Changelog\n> 古い分は git 履歴に任せる。\n\n## 2026-11\n{items}\n")
        };
        let compact =
            document("- **成果** 2026-11-05 ⏳: 要約\n- **成果** 2026-11-04/v1.2.3: 要約");
        assert!(
            inspect_changelog_with_style(compact.as_bytes(), ChangelogStyle::Compact).is_empty()
        );
        let old = inspect_changelog(compact.as_bytes());
        assert!(old.iter().all(|f| f.message == "CHANGELOG.md のトップレベル項目は - **成果（YYYY-MM-DD）**: 要約 の形にしてください"));
        assert_eq!(old.len(), 2);
        for item in [
            "- **成果（2026-11-05）**: 要約",
            "- **成果** 2026-11-05: 要約",
        ] {
            let found =
                inspect_changelog_with_style(document(item).as_bytes(), ChangelogStyle::Compact);
            assert_eq!(found.len(), 1);
            assert!(found[0].message.contains("release.changelogStamp"));
        }
        for (items, message) in [
            ("- **成果** 2026-10-05 ⏳: 要約", "年月が見出し"),
            (
                "- **成果** 2026-11-04 ⏳: 要約\n- **成果** 2026-11-05/v1.2.3: 要約",
                "新しい日付",
            ),
        ] {
            let found =
                inspect_changelog_with_style(document(items).as_bytes(), ChangelogStyle::Compact);
            assert!(
                found.iter().any(|f| f.message.contains(message)),
                "{found:?}"
            );
        }
    }

    #[test]
    fn valid_records_pass() {
        assert!(findings(TODO, CHANGELOG).is_empty());
        // fence の中の例は見ない。
        let fenced = format!("{TODO}\n```text\n## 例\n  - 例\n- [ ] 例\n```\n");
        assert!(findings(&fenced, CHANGELOG).is_empty());
    }

    /// 4 語を順に、項目付きで使えば通る。全部は要らない。`###` と fence の中は見ない。
    #[test]
    fn todo_sections_in_order_pass() {
        let all = "# TODO\n\n## 進行中\n\n- [ ] **a**\n\n## 次に着手\n\n- [ ] **b**\n\n### 補足\n\n## 待ち\n\n- [ ] **c**\n\n## いつか\n\n- [ ] **d**\n";
        assert!(findings(all, CHANGELOG).is_empty());
        let some = "# TODO\n\n## 次に着手\n\n- [ ] **b**\n\n## いつか\n\n- [ ] **d**\n\n```text\n## Stage 1 — 例\n```\n";
        assert!(findings(some, CHANGELOG).is_empty());
    }

    /// 項目の無い（見出しだけの）セクションは許す（2026-10-09 決定）。語彙と順は引き続き守る。
    #[test]
    fn a_heading_without_items_is_allowed() {
        let empty_last = format!("{TODO}\n## 待ち\n\n");
        assert!(findings(&empty_last, CHANGELOG).is_empty());
        let empty_middle = format!("{TODO}\n## 待ち\n\n### 補足\n\n## いつか\n\n- [ ] **x**\n");
        assert!(findings(&empty_middle, CHANGELOG).is_empty());
        let wrong_order = format!("{TODO}\n## いつか\n\n## 待ち\n\n");
        assert_eq!(findings(&wrong_order, CHANGELOG).len(), 1);
    }

    /// 見出しの規則は、1 つずつ壊すと落ちる。`check-staged-docs` の [`inspect_todo`] も同じ判定で落ちる。
    #[test]
    fn each_todo_heading_rule_fails_on_its_own() {
        let cases = [
            ("\n## Stage 1 — 今\n\n- [ ] **x**\n", "だけにしてください"),
            ("\n## Now\n\n- [ ] **x**\n", "だけにしてください"),
            ("\n## 🚧 待ち\n\n- [ ] **x**\n", "だけにしてください"),
            (
                "\n## いつか\n\n- [ ] **x**\n\n## 待ち\n\n- [ ] **y**\n",
                "の順に 1 回ずつ",
            ),
            ("\n## 進行中\n\n- [ ] **x**\n", "の順に 1 回ずつ"),
        ];
        for (append, needle) in cases {
            let todo = format!("{TODO}{append}");
            let found = findings(&todo, CHANGELOG);
            assert_eq!(found.len(), 1, "{append:?}: {found:?}");
            assert!(found[0].contains("[todo-layout]"), "{found:?}");
            assert!(found[0].contains(needle), "{needle}: {found:?}");
            let staged = inspect_todo(todo.as_bytes());
            assert_eq!(staged.len(), 1, "{append:?}: {staged:?}");
            assert_eq!(staged[0].kind, FindingKind::Error);
            assert!(staged[0].message.contains(needle), "{needle}: {staged:?}");
        }
    }

    /// 移設元由来の項目の各規則は、1 つずつ壊すと落ちる。
    #[test]
    fn each_todo_layout_rule_fails_on_its_own() {
        let cases = [
            ("- ~~**終わった**~~\n", "取り消し線"),
            ("- [ ] 太字の無い項目\n", "成果単位の名前"),
            (
                "\n## 待ち\n\n  - 孤立した補足\n- [ ] **x**\n",
                "親項目のない子箇条書き",
            ),
            ("- [x] **終わった**\n", "- [x] 項目を残せません"),
        ];
        for (append, needle) in cases {
            let found = findings(&format!("{TODO}{append}"), CHANGELOG);
            assert_eq!(found.len(), 1, "{append:?}: {found:?}");
            assert!(found[0].starts_with("TODO.md:"), "{found:?}");
            assert!(found[0].contains(needle), "{needle}: {found:?}");
        }
    }

    /// 共通の CHANGELOG の形（移設元の `- **要約**: 本文` より厳しい。日付と月の一致まで見る）。
    #[test]
    fn changelog_follows_the_island_standard() {
        let cases = [
            (
                "\n## 2026-10\n\n- **後の月（2026-10-01）**: 本文。\n",
                "新しい月から",
            ),
            ("\n## v0.1\n", "## YYYY-MM だけ"),
            ("\n## 2026-13\n", "## YYYY-MM だけ"),
            ("\n## 2026-09 extra\n", "## YYYY-MM だけ"),
            ("- 要約の無い項目\n", "- **成果（YYYY-MM-DD）**: 要約"),
            (
                "- **月違い（2026-08-01）**: 本文。\n",
                "見出し 2026-09 と一致しません",
            ),
        ];
        for (append, needle) in cases {
            let found = findings(TODO, &format!("{CHANGELOG}{append}"));
            assert_eq!(found.len(), 1, "{append:?}: {found:?}");
            assert!(found[0].contains(needle), "{needle}: {found:?}");
        }
    }

    /// 容量上限は表の検査が出すので、ここでは二重に数えない。
    #[test]
    fn size_is_not_reported_by_the_format_check() {
        let long = format!("{TODO}{}", "- [ ] **x**\n".repeat(3_001));
        assert!(long.len() > TODO_MAX_BYTES);
        assert!(findings(&long, CHANGELOG).is_empty());
    }
}
