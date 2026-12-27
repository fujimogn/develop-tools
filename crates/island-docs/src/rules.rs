//! link と容量上限の外にある検査項目の結果の形。各項目は自分の module（[`crate::docs`]、
//! [`crate::adr`]、[`crate::openspec`]、[`crate::records`]、[`crate::emoji`]、[`crate::retired`]）
//! が [`RuleFinding`] を返し、[`crate::check`] が `--staged` の絞り込みをする。

use std::fmt;

/// 検査項目。表示の label は試走の集計（design §5.4）にも使う。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Rule {
    RequiredFile,
    DocsLayout,
    DocsName,
    Heading,
    DuplicateAnchor,
    Index,
    Adr,
    OpenSpec,
    Todo,
    /// TODO の見出し・項目の形を検査する（design §5.5）。
    TodoLayout,
    Changelog,
    Emoji,
    RetiredTerm,
    /// 本文の path と `bin/` のコマンドの実在（[`crate::path_refs`]）。
    PathReference,
    /// 宣言の無い Python（[`crate::python`]）。
    Python,
}

impl Rule {
    pub fn label(self) -> &'static str {
        match self {
            Self::RequiredFile => "required-file",
            Self::DocsLayout => "docs-layout",
            Self::DocsName => "docs-name",
            Self::Heading => "h1",
            Self::DuplicateAnchor => "duplicate-anchor",
            Self::Index => "index",
            Self::Adr => "adr",
            Self::OpenSpec => "openspec",
            Self::Todo => "todo",
            Self::TodoLayout => "todo-layout",
            Self::Changelog => "changelog",
            Self::Emoji => "emoji",
            Self::RetiredTerm => "retired-term",
            Self::PathReference => "path",
            Self::Python => "python",
        }
    }
}

/// 検査項目の問題 1 件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleFinding {
    pub rule: Rule,
    /// 問題のある path（repo root からの `/` 区切り。dir のこともある）。
    pub path: String,
    pub line: Option<usize>,
    pub message: String,
    /// `path` の他に、変われば結果が変わる path（`--staged` はこれが変わったときも報告する）。
    pub related: Vec<String>,
}

impl RuleFinding {
    pub fn new(rule: Rule, path: &str, message: impl Into<String>) -> Self {
        Self {
            rule,
            path: path.to_owned(),
            line: None,
            message: message.into(),
            related: Vec::new(),
        }
    }

    #[must_use]
    pub fn at(mut self, line: usize) -> Self {
        self.line = Some(line);
        self
    }

    #[must_use]
    pub fn related<'a>(mut self, paths: impl IntoIterator<Item = &'a str>) -> Self {
        self.related.extend(paths.into_iter().map(str::to_owned));
        self
    }
}

impl fmt::Display for RuleFinding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.line {
            Some(line) => write!(f, "{}:{line}: ", self.path)?,
            None => write!(f, "{}: ", self.path)?,
        }
        write!(f, "[{}] {}", self.rule.label(), self.message)
    }
}

/// 規則の組の唯一の定義。repo は名前だけを宣言し、規則を個別に外さない。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Profile {
    #[default]
    All,
    PublicIndependent,
}

impl Profile {
    pub fn from_name(name: Option<&str>) -> Result<Self, String> {
        match name {
            None => Ok(Self::All),
            Some("public-independent") => Ok(Self::PublicIndependent),
            Some(name) => Err(format!("未知の docsProfile: {name}")),
        }
    }

    pub fn includes(self, rule: Rule) -> bool {
        self == Self::All || matches!(rule, Rule::Index | Rule::Python | Rule::DuplicateAnchor)
    }

    pub fn script_references(self) -> bool {
        self == Self::All
    }
}
