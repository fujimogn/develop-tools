//! 島の repo に、宣言の無い Python を置かない（ADR-0040 §6）。
//!
//! 例外は repo の `.config/develop-tools.json` の `python.allowed` に path と理由を足す。
//! 由来の記録（`UPSTREAM.md`）を持つ外来 skill は宣言なしで通す。

use std::path::Path;

use develop_core::{develop_tools_manifest, file_name::is_upstream_provenance};

use crate::check::Input;
use crate::rules::{Rule, RuleFinding};

const SKILLS_DIR: &str = ".claude/skills";

pub fn is_source(path: &str) -> bool {
    Path::new(path)
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("py"))
}

pub fn check(input: &Input) -> Vec<RuleFinding> {
    let external_skills: Vec<String> = input
        .snapshot
        .markdown()
        .filter_map(|(path, text)| {
            let directory = path.strip_suffix("/UPSTREAM.md")?;
            let name = directory.strip_prefix(SKILLS_DIR)?.strip_prefix('/')?;
            is_upstream_provenance(text.ok()?.as_bytes(), name).then(|| directory.to_owned())
        })
        .collect();
    input
        .python
        .iter()
        .filter(|path| {
            !input
                .python_allowed
                .iter()
                .chain(&external_skills)
                .any(|allowed| Path::new(path).starts_with(allowed))
        })
        .map(|path| {
            RuleFinding::new(
                Rule::Python,
                path,
                format!(
                    "Python は置けません。sh・TS（Bun）・Rust で書いてください。理由のある例外は {} の python.allowed に path と reason を足します",
                    develop_tools_manifest::PATH
                ),
            )
            // 例外の根拠が変われば、触れていない Python も報告し直す。
            .related([develop_tools_manifest::PATH])
            .related(skill_provenance(path).as_deref())
        })
        .collect()
}

/// skill の配下の path に対する由来の記録。
fn skill_provenance(path: &str) -> Option<String> {
    let (name, _) = path
        .strip_prefix(SKILLS_DIR)?
        .strip_prefix('/')?
        .split_once('/')?;
    Some(format!("{SKILLS_DIR}/{name}/UPSTREAM.md"))
}
