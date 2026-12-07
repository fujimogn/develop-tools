//! The released and pending sections of the public CHANGELOG format.

use crate::{changelog_title::valid_date, release_tag::Version};
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

const UNRELEASED: &str = "## [Unreleased]";
const CATEGORIES: &[&str] = &[
    "Added",
    "Changed",
    "Deprecated",
    "Removed",
    "Fixed",
    "Security",
];

pub struct PublicChangelog<'a> {
    text: &'a str,
    pending: Range<usize>,
    pending_entries: bool,
    releases: BTreeMap<&'a str, Range<usize>>,
}

#[derive(Clone, Copy)]
enum Section<'a> {
    Pending,
    Release(&'a str),
}

#[derive(Default)]
struct CategoryEntries<'a> {
    seen: BTreeSet<&'a str>,
    current: Option<(&'a str, bool)>,
}

impl<'a> CategoryEntries<'a> {
    fn start(&mut self, name: &'a str) -> Result<(), String> {
        self.finish()?;
        if !CATEGORIES.contains(&name) || !self.seen.insert(name) {
            return Err(format!("unknown or duplicate category: {name}"));
        }
        self.current = Some((name, false));
        Ok(())
    }

    fn finish(&self) -> Result<(), String> {
        if let Some((name, false)) = self.current {
            return Err(format!("category {name} requires a list entry"));
        }
        Ok(())
    }

    fn has_entries(&self) -> bool {
        self.current.is_some_and(|(_, has_entries)| has_entries)
    }

    fn body_line(&mut self, line: &str, indented: bool) -> Result<(), String> {
        if line.trim().is_empty() {
            return Ok(());
        }
        let Some((_, has_entries)) = &mut self.current else {
            return Err("put entries under an English category heading".into());
        };
        if !indented && list_entry(line) {
            *has_entries = true;
        }
        if !*has_entries {
            return Err("start the category with a list entry".into());
        }
        Ok(())
    }
}

impl<'a> PublicChangelog<'a> {
    pub fn parse(text: &'a str) -> Result<Self, String> {
        let mut result = Self {
            text,
            pending: 0..0,
            pending_entries: false,
            releases: BTreeMap::new(),
        };
        let mut offset = 0;
        let mut section = None;
        let mut category = CategoryEntries::default();
        let mut fence = None;

        for (index, raw) in text.split_inclusive('\n').enumerate() {
            let position = offset;
            offset += raw.len();
            let error = |reason: &str| format!("keep-a-changelog: line {}: {reason}", index + 1);
            let plain = raw.trim_end_matches(['\r', '\n']);
            let line = plain.trim_start_matches(' ');
            let indent = plain.len() - line.len();
            let markdown = line.trim_end_matches([' ', '\t']);
            if fence_line(line, indent, category.has_entries(), &mut fence) {
                continue;
            }
            if has_reference_definition(&text[position..]) {
                return Err(error(
                    "Markdown link reference definition is not supported; use an inline link",
                ));
            }
            if indent <= 3 && heading(markdown, "##") {
                category.finish().map_err(|reason| error(&reason))?;
                if let Some((previous, start)) = section.take() {
                    result.record(previous, start..position, category.has_entries())?;
                }
                let next = if markdown == UNRELEASED {
                    if result.pending.start != 0 {
                        return Err(error("duplicate [Unreleased] section"));
                    }
                    Section::Pending
                } else {
                    if result.pending.start == 0 {
                        return Err(error("[Unreleased] must come before the version sections"));
                    }
                    Section::Release(release_heading(markdown).ok_or_else(|| {
                        error("expected an ASCII ## [X.Y.Z] - YYYY-MM-DD version heading")
                    })?)
                };
                section = Some((next, offset));
                category = CategoryEntries::default();
            } else if section.is_some() {
                if indent <= 3 && heading(markdown, "###") {
                    category
                        .start(markdown[3..].trim_start_matches([' ', '\t']))
                        .map_err(|reason| error(&reason))?;
                } else if indent <= 3 && heading(markdown, "#") {
                    return Err(error("unexpected top-level heading after [Unreleased]"));
                } else {
                    category
                        .body_line(line, indent != 0)
                        .map_err(|reason| error(&reason))?;
                }
            }
        }
        category
            .finish()
            .map_err(|reason| format!("keep-a-changelog: {reason}"))?;
        let (last, start) = section.ok_or("keep-a-changelog: missing ## [Unreleased]")?;
        result.record(last, start..text.len(), category.has_entries())?;
        Ok(result)
    }

    fn record(
        &mut self,
        section: Section<'a>,
        body: Range<usize>,
        entries: bool,
    ) -> Result<(), String> {
        match section {
            Section::Pending => {
                self.pending = body;
                self.pending_entries = entries;
            }
            Section::Release(version) => {
                if !entries {
                    return Err(format!(
                        "keep-a-changelog: version {version} has no entries"
                    ));
                }
                if self.releases.insert(version, body).is_some() {
                    return Err(format!(
                        "keep-a-changelog: duplicate version section {version}"
                    ));
                }
            }
        }
        Ok(())
    }

    pub fn unreleased(&self) -> &'a str {
        &self.text[self.pending.clone()]
    }

    pub fn unreleased_has_entries(&self) -> bool {
        self.pending_entries
    }

    pub fn release(&self, version: &str) -> Option<&'a str> {
        self.releases
            .get(version)
            .map(|range| &self.text[range.clone()])
    }

    pub fn stamp(&self, version: &str, date: &str) -> Result<String, String> {
        if version.parse::<Version>().is_err() || !valid_date(date) {
            return Err("keep-a-changelog: invalid release version or date".into());
        }
        if self.release(version).is_some() {
            return Err(format!(
                "keep-a-changelog: version {version} already exists"
            ));
        }
        if !self.unreleased_has_entries() {
            return Err("keep-a-changelog: [Unreleased] has no entries".into());
        }
        let prefix = &self.text[..self.pending.start];
        let newline = if prefix.ends_with("\r\n") {
            "\r\n"
        } else {
            "\n"
        };
        let body = self.unreleased();
        let separator = if body.starts_with(['\n', '\r']) {
            ""
        } else {
            newline
        };
        Ok(format!(
            "{prefix}{newline}## [{version}] - {date}{newline}{separator}{body}{}",
            &self.text[self.pending.end..]
        ))
    }
}

fn heading(line: &str, marker: &str) -> bool {
    line.strip_prefix(marker)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with([' ', '\t']))
}

fn release_heading(line: &str) -> Option<&str> {
    let (version, date) = line.strip_prefix("## [")?.split_once("] - ")?;
    (version.parse::<Version>().is_ok() && valid_date(date)).then_some(version)
}

struct Fence {
    marker: u8,
    length: usize,
    indent: usize,
    quotes: usize,
}

fn fence_line(line: &str, indent: usize, inside_item: bool, fence: &mut Option<Fence>) -> bool {
    let (quotes, content) = quote_content(line);
    if let Some(open) = fence {
        if quotes < open.quotes {
            *fence = None;
        } else {
            let run = content
                .bytes()
                .take_while(|byte| *byte == open.marker)
                .count();
            if quotes == open.quotes
                && indent <= open.indent.max(3)
                && run >= open.length
                && content[run..].trim().is_empty()
            {
                *fence = None;
            }
            return true;
        }
    }
    let Some(&marker @ (b'`' | b'~')) = content.as_bytes().first() else {
        return false;
    };
    let length = content.bytes().take_while(|byte| *byte == marker).count();
    if (indent > 3 && !inside_item)
        || length < 3
        || (marker == b'`' && content[length..].contains('`'))
    {
        return false;
    }
    *fence = Some(Fence {
        marker,
        length,
        indent,
        quotes,
    });
    true
}

fn quote_content(line: &str) -> (usize, &str) {
    let mut quotes = 0;
    let mut content = line;
    while let Some(rest) = content.strip_prefix('>') {
        quotes += 1;
        content = rest.trim_start_matches([' ', '\t']);
    }
    (quotes, content)
}

fn list_entry(line: &str) -> bool {
    line.strip_prefix("- ")
        .is_some_and(|body| !body.trim().is_empty())
}

fn has_reference_definition(source: &str) -> bool {
    let mut candidate = source.trim_start_matches([' ', '\t']);
    // A definition can also be indented in a list or quoted.
    loop {
        if let Some(rest) = candidate.strip_prefix('>') {
            candidate = rest.trim_start_matches([' ', '\t']);
        } else if let Some(rest) = candidate
            .strip_prefix("- ")
            .or_else(|| candidate.strip_prefix("+ "))
            .or_else(|| candidate.strip_prefix("* "))
        {
            candidate = rest.trim_start_matches([' ', '\t']);
        } else {
            break;
        }
    }
    let Some(label) = candidate.strip_prefix('[') else {
        return false;
    };
    let mut escaped = false;
    for (index, ch) in label.char_indices().take(1000) {
        if escaped {
            escaped = false;
        } else {
            match ch {
                '\\' => escaped = true,
                '[' => return false,
                ']' => return index > 0 && label[index + 1..].starts_with(':'),
                _ => {}
            }
        }
        if ch == '\n'
            && label[index + 1..]
                .trim_start_matches([' ', '\t', '\r'])
                .starts_with('\n')
        {
            return false;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stamp_preserves_crlf_and_released_bytes() {
        let before = "# Changelog\r\n\r\n## [Unreleased]\r\n\r\n### Added\r\n\r\n- [New command](https://example.org/new).\r\n\r\n## [1.2.3] - 2026-12-01\r\n\r\n### Fixed\r\n\r\n- Before.";
        let parsed = PublicChangelog::parse(before).unwrap();
        let stamped = parsed.stamp("1.2.4", "2026-12-10").unwrap();
        assert_eq!(
            stamped,
            "# Changelog\r\n\r\n## [Unreleased]\r\n\r\n## [1.2.4] - 2026-12-10\r\n\r\n### Added\r\n\r\n- [New command](https://example.org/new).\r\n\r\n## [1.2.3] - 2026-12-01\r\n\r\n### Fixed\r\n\r\n- Before."
        );
        let released = PublicChangelog::parse(&stamped).unwrap();
        assert_eq!(released.release("1.2.4"), Some(parsed.unreleased()));
        assert_eq!(released.release("1.2.3"), parsed.release("1.2.3"));
        assert!(!released.unreleased_has_entries());
        assert!(released.stamp("1.2.5", "2026-12-10").is_err());
    }

    #[test]
    fn format_refuses_duplicate_structures_and_reference_definitions() {
        let good = "# Changelog\n\n## [Unreleased]\n\n### Added\n\n- Provide an example.\n\n```md\n[Unreleased]: https://example.org/compare\n## [Unreleased]\n```\n";
        assert!(PublicChangelog::parse(good).is_ok());
        let quoted =
            format!("{good}\n> ```md\n> [Unreleased]: https://example.org/compare\n> ```\n");
        assert!(PublicChangelog::parse(&quoted).is_ok());
        for extra in [
            "\n[Unreleased]: https://example.org/compare\n",
            "\n  [word\\] within label]: https://example.org/value\n",
            "\n[label starts\n  and ends]: https://example.org/value\n",
        ] {
            let text = format!("{good}{extra}");
            assert!(
                PublicChangelog::parse(&text)
                    .err()
                    .unwrap()
                    .contains("reference definition")
            );
        }
        for extra in [
            "\n## [Unreleased]\n",
            "\n### Added\n\n- Duplicate category.\n",
            "\n## [1.2.3] - 2026-02-29\n\n### Fixed\n\n- Invalid date.\n",
        ] {
            assert!(
                PublicChangelog::parse(&format!("{good}{extra}")).is_err(),
                "{extra}"
            );
        }
    }
}
