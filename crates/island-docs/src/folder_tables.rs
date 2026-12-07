//! docs フォルダの宣言を、指定された Markdown の生成区画へ描画する。

use crate::constants::{DocsFolders, ScopeTable};

const RECOMMENDED_HEADER: [&str; 2] = [
    "| ジャンル | フォルダ | 意味合い（何を置くか・置かないか） | 寄せる旧名 |",
    "|---|---|---|---|",
];
const DISCOURAGED_HEADER: [&str; 2] = ["| フォルダ | 扱い |", "|---|---|"];

struct Marker {
    start: usize,
    end: usize,
}

struct Region {
    begin: Marker,
    end: Marker,
    newline: &'static str,
}

impl Region {
    fn find(document: &str, table: &str) -> Result<Self, String> {
        let begin = find_marker(document, &format!("<!-- BEGIN docs-folders:{table} -->"))?;
        let end = find_marker(document, &format!("<!-- END docs-folders:{table} -->"))?;
        if begin.end > end.start {
            return Err(format!(
                "docs_folders_boundary_invalid: {table} の BEGIN を END の前に置いてください"
            ));
        }
        let newline = if document[begin.start..begin.end].ends_with("\r\n") {
            "\r\n"
        } else {
            "\n"
        };
        Ok(Self {
            begin,
            end,
            newline,
        })
    }
}

fn find_marker(document: &str, marker: &str) -> Result<Marker, String> {
    let mut offset = 0;
    let mut found = None;
    let invalid = || format!("docs_folders_boundary_invalid: {marker} を1行で1つ置いてください");
    for line in document.split_inclusive('\n') {
        let end = offset + line.len();
        if line.trim() == marker {
            let content = line
                .strip_suffix("\r\n")
                .or_else(|| line.strip_suffix('\n'))
                .unwrap_or(line);
            if content != marker || found.is_some() {
                return Err(invalid());
            }
            found = Some(Marker { start: offset, end });
        }
        offset = end;
    }
    found.ok_or_else(invalid)
}

fn cell(value: &str) -> Result<String, String> {
    if value.contains(['\r', '\n']) {
        return Err("docs_folders_scope_invalid: 分類と説明は1行で宣言してください".into());
    }
    Ok(value.replace('\\', "\\\\").replace('|', "\\|"))
}

fn recommended_rows(folders: &DocsFolders) -> impl Iterator<Item = Result<String, String>> + '_ {
    folders.recommended.iter().map(|row| {
        let aliases = if row.aliases.is_empty() {
            "—".to_owned()
        } else {
            row.aliases
                .iter()
                .map(|alias| format!("`{alias}/`"))
                .collect::<Vec<_>>()
                .join("、")
        };
        Ok(format!(
            "| {} | `{}/` | {} | {aliases} |",
            cell(&row.category)?,
            row.name,
            cell(&row.description)?,
        ))
    })
}

fn discouraged_rows(folders: &DocsFolders) -> impl Iterator<Item = Result<String, String>> + '_ {
    folders
        .discouraged
        .iter()
        .map(|row| Ok(format!("| `{}/` | {} |", row.name, cell(&row.description)?)))
}

fn append_table(
    output: &mut String,
    header: [&str; 2],
    rows: impl Iterator<Item = Result<String, String>>,
    newline: &str,
) -> Result<(), String> {
    for line in header {
        output.push_str(line);
        output.push_str(newline);
    }
    for line in rows {
        output.push_str(&line?);
        output.push_str(newline);
    }
    Ok(())
}

/// 2つの生成区画だけを置き換え、囲いと外側を元の byte 列のまま返す。
pub fn render(scope: &ScopeTable, document: &str) -> Result<String, String> {
    let folders = scope.docs_folders().ok_or(
        "docs_folders_scope_invalid: docsFolders を含む version 2 の scope を指定してください",
    )?;
    let recommended = Region::find(document, "recommended")?;
    let discouraged = Region::find(document, "discouraged")?;
    if recommended.end.end > discouraged.begin.start {
        return Err(
            "docs_folders_boundary_invalid: recommended、discouraged の順で囲いを置いてください"
                .into(),
        );
    }

    let mut output = String::with_capacity(document.len());
    output.push_str(&document[..recommended.begin.end]);
    append_table(
        &mut output,
        RECOMMENDED_HEADER,
        recommended_rows(folders),
        recommended.newline,
    )?;
    output.push_str(&document[recommended.end.start..discouraged.begin.end]);
    append_table(
        &mut output,
        DISCOURAGED_HEADER,
        discouraged_rows(folders),
        discouraged.newline,
    )?;
    output.push_str(&document[discouraged.end.start..]);
    Ok(output)
}
