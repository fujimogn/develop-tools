use std::fmt::Write as _;
use toml::de::{DeArray, DeTable, DeValue};

use super::{INVALID, allowed_fields, field, field_text, named_table, short_text};

pub(super) struct Topology {
    title: String,
    subtitle: String,
    description: String,
    caption: String,
    accent: Option<Accent>,
    diagram: Diagram,
}

enum Diagram {
    Hub {
        center: String,
        store: String,
        connection: String,
        nodes: Vec<Node>,
    },
    Nested {
        outer: String,
        container: String,
        summary: String,
        return_label: String,
        children: Vec<Pane>,
    },
}

struct Node {
    name: String,
    role: String,
    members: Vec<String>,
}

struct Pane {
    name: String,
    member: String,
    hook: String,
}

struct Accent([u8; 3]);

impl Accent {
    fn parse(table: &DeTable<'_>) -> Result<Self, String> {
        allowed_fields(table, "theme", &["mode", "accent"])?;
        if field(table, "mode").and_then(DeValue::as_str) != Some("light-dark") {
            return Err(format!("{INVALID}: theme.mode must be light-dark"));
        }
        let digits = field(table, "accent")
            .and_then(DeValue::as_str)
            .and_then(|value| value.strip_prefix('#'))
            .filter(|value| value.len() == 6 && value.bytes().all(|byte| byte.is_ascii_hexdigit()))
            .ok_or_else(|| format!("{INVALID}: theme.accent must be #RRGGBB"))?;
        let color = u32::from_str_radix(digits, 16).expect("validated 6-digit hex");
        let [_, red, green, blue] = color.to_be_bytes();
        Ok(Self([red, green, blue]))
    }

    fn color(&self, dark: bool) -> String {
        let [red, green, blue] = self.0.map(|channel| {
            if dark {
                let channel = u16::from(channel);
                (channel + (255 - channel) * 2 / 5) as u8
            } else {
                channel
            }
        });
        format!("#{red:02x}{green:02x}{blue:02x}")
    }
}

fn entries<'a, 'i>(
    table: &'a DeTable<'i>,
    key: &str,
    range: std::ops::RangeInclusive<usize>,
) -> Result<&'a DeArray<'i>, String> {
    field(table, key)
        .and_then(DeValue::as_array)
        .filter(|values| range.contains(&values.len()))
        .ok_or_else(|| {
            format!(
                "{INVALID}: {key} must have {} to {} entries",
                range.start(),
                range.end()
            )
        })
}

fn node(value: &DeValue<'_>) -> Result<Node, String> {
    let table = value
        .as_table()
        .ok_or_else(|| format!("{INVALID}: nodes must contain tables"))?;
    allowed_fields(table, "node", &["name", "role", "members"])?;
    let members = entries(table, "members", 1..=2)?
        .iter()
        .map(|item| {
            let member = item
                .get_ref()
                .as_str()
                .ok_or_else(|| format!("{INVALID}: members must contain strings"))?;
            short_text(member, "member", 11)
        })
        .collect::<Result<_, _>>()?;
    Ok(Node {
        name: field_text(table, "name", 12)?,
        role: field_text(table, "role", 12)?,
        members,
    })
}

fn pane(value: &DeValue<'_>) -> Result<Pane, String> {
    let table = value
        .as_table()
        .ok_or_else(|| format!("{INVALID}: children must contain tables"))?;
    allowed_fields(table, "child", &["name", "member", "hook"])?;
    Ok(Pane {
        name: field_text(table, "name", 14)?,
        member: field_text(table, "member", 13)?,
        hook: field_text(table, "hook", 13)?,
    })
}

impl Topology {
    pub(super) fn parse(table: &DeTable<'_>, kind: &str) -> Result<Self, String> {
        let mut keys = vec![
            "kind",
            "title",
            "subtitle",
            "description",
            "caption",
            "theme",
        ];
        let diagram = match kind {
            "hub" => {
                keys.extend(["center", "store", "connection", "nodes"]);
                Diagram::Hub {
                    center: field_text(table, "center", 24)?,
                    store: field_text(table, "store", 22)?,
                    connection: field_text(table, "connection", 24)?,
                    nodes: entries(table, "nodes", 2..=4)?
                        .iter()
                        .map(|item| node(item.get_ref()))
                        .collect::<Result<_, _>>()?,
                }
            }
            "nested" => {
                keys.extend(["outer", "container", "summary", "return_label", "children"]);
                Diagram::Nested {
                    outer: field_text(table, "outer", 24)?,
                    container: field_text(table, "container", 24)?,
                    summary: field_text(table, "summary", 48)?,
                    return_label: field_text(table, "return_label", 24)?,
                    children: entries(table, "children", 1..=3)?
                        .iter()
                        .map(|item| pane(item.get_ref()))
                        .collect::<Result<_, _>>()?,
                }
            }
            _ => unreachable!("only topology kinds are handled here"),
        };
        allowed_fields(table, kind, &keys)?;
        let accent = table
            .contains_key("theme")
            .then(|| named_table(table, "theme").and_then(Accent::parse))
            .transpose()?;
        Ok(Self {
            title: field_text(table, "title", 28)?,
            subtitle: field_text(table, "subtitle", 46)?,
            description: field_text(table, "description", 220)?,
            caption: field_text(table, "caption", 60)?,
            accent,
            diagram,
        })
    }

    pub(super) fn has_pair(&self) -> bool {
        self.accent.is_some()
    }

    pub(super) fn render(&self, dark: bool) -> String {
        let (paper, ink, panel, muted, border) = if dark {
            ("#18101d", "#f4e9f5", "#2b1d32", "#d4bed3", "#986794")
        } else {
            ("#fcf8fc", "#2b1730", "#f7edf6", "#604964", "#b877b5")
        };
        let accent = self
            .accent
            .as_ref()
            .unwrap_or(&Accent([57, 101, 155]))
            .color(dark);
        let Self {
            title,
            subtitle,
            description,
            caption,
            diagram,
            ..
        } = self;
        let mut svg = format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="960" height="504" viewBox="0 0 960 504" role="img" aria-labelledby="title description">
<title id="title">{title}</title>
<desc id="description">{description}</desc>
<defs><marker id="arrow" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="6" markerHeight="6" orient="auto"><path d="M0 0L10 5L0 10Z" fill="{ink}"/></marker></defs>
<style>
.frame {{ fill: {paper}; stroke: {border}; }}
.panel {{ fill: {panel}; stroke: {border}; }}
.line {{ fill: none; stroke: {ink}; stroke-width: 2; }}
.return {{ stroke-dasharray: 6 4; }}
.muted {{ fill: {muted}; }}
</style>
<g font-family="system-ui, sans-serif" font-size="16" fill="{ink}">
<rect class="frame" x="1" y="1" width="958" height="502" rx="19" stroke-width="2"/>
<rect id="heading-accent" x="32" y="28" width="6" height="53" rx="3" fill="{accent}"/>
<text x="52" y="49" font-size="26" font-weight="700">{title}</text>
<text class="muted" x="52" y="76">{subtitle}</text>
"##
        );
        match diagram {
            Diagram::Hub {
                center,
                store,
                connection,
                nodes,
            } => {
                hub(&mut svg, center, store, connection, nodes);
            }
            Diagram::Nested {
                outer,
                container,
                summary,
                return_label,
                children,
            } => {
                nested(&mut svg, outer, container, summary, return_label, children);
            }
        }
        writeln!(
            svg,
            r#"<text class="muted" x="32" y="473" font-size="14">{caption}</text>"#
        )
        .expect("writing to a string");
        super::finish(svg)
    }
}

fn rect(svg: &mut String, class: &str, x: usize, y: usize, width: usize, height: usize) {
    writeln!(
        svg,
        r#"<rect class="{class}" x="{x}" y="{y}" width="{width}" height="{height}" rx="8"/>"#
    )
    .expect("writing to a string");
}

fn text(svg: &mut String, x: usize, y: usize, value: &str) {
    writeln!(
        svg,
        r#"<text x="{x}" y="{y}" text-anchor="middle">{value}</text>"#
    )
    .expect("writing to a string");
}

fn hub(svg: &mut String, center: &str, store: &str, connection: &str, nodes: &[Node]) {
    rect(svg, "panel", 260, 104, 440, 85);
    text(svg, 480, 134, center);
    rect(svg, "frame", 278, 146, 404, 31);
    text(svg, 480, 167, store);

    let width = (896 - 16 * (nodes.len() - 1)) / nodes.len();
    for (index, node) in nodes.iter().enumerate() {
        let x = 32 + index * (width + 16);
        let middle = x + width / 2;
        writeln!(
            svg,
            r##"<path class="line" d="M480 189V234H{middle}V269" marker-end="url(#arrow)"/>"##
        )
        .expect("writing to a string");
        rect(svg, "panel", x, 272, width, 144);
        text(svg, middle, 299, &node.name);
        text(svg, middle, 324, &node.role);
        for (index, member) in node.members.iter().enumerate() {
            let y = 335 + index * 34;
            rect(svg, "frame", x + 12, y, width - 24, 29);
            text(svg, middle, y + 20, member);
        }
    }
    rect(svg, "frame", 270, 208, 420, 30);
    text(svg, 480, 229, connection);
}

fn nested(
    svg: &mut String,
    outer: &str,
    container: &str,
    summary: &str,
    return_label: &str,
    children: &[Pane],
) {
    rect(svg, "panel", 32, 104, 896, 339);
    rect(svg, "frame", 56, 120, 800, 58);
    text(svg, 456, 144, outer);
    text(svg, 456, 166, summary);
    svg.push_str(
        r##"<path class="line" d="M456 178V216" marker-end="url(#arrow)"/>
"##,
    );
    rect(svg, "frame", 56, 219, 800, 172);
    text(svg, 456, 246, container);

    let width = (760 - 16 * (children.len() - 1)) / children.len();
    for (index, child) in children.iter().enumerate() {
        let x = 76 + index * (width + 16);
        let middle = x + width / 2;
        rect(svg, "panel", x, 261, width, 116);
        text(svg, middle, 286, &child.name);
        rect(svg, "frame", x + 12, 297, width - 24, 66);
        text(svg, middle, 322, &child.member);
        text(svg, middle, 349, &child.hook);
        writeln!(svg, r#"<path class="line return" d="M{middle} 356V411"/>"#)
            .expect("writing to a string");
    }
    let first = 76 + width / 2;
    writeln!(
        svg,
        r##"<path class="line return" d="M{first} 411H896V149H859" marker-end="url(#arrow)"/>"##
    )
    .expect("writing to a string");
    rect(svg, "frame", 252, 397, 408, 29);
    text(svg, 456, 418, return_label);
}
