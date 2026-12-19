use std::fmt::Write as _;
use toml::de::{DeArray, DeTable, DeValue};

use super::style::{Role, Style};
use super::{INVALID, allowed_fields, field, field_text, short_text};

pub(super) struct Topology {
    title: String,
    subtitle: String,
    description: String,
    caption: String,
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
            "locale",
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
        Ok(Self {
            title: field_text(table, "title", 28)?,
            subtitle: field_text(table, "subtitle", 46)?,
            description: field_text(table, "description", 220)?,
            caption: field_text(table, "caption", 60)?,
            diagram,
        })
    }

    pub(super) fn render(&self, style: &Style, dark: bool) -> String {
        let [paper, ink, panel, muted, border, accent] = [
            Role::Paper,
            Role::Ink,
            Role::Panel,
            Role::Muted,
            Role::Border,
            Role::Accent,
        ]
        .map(|role| style.color(role, dark));
        let (frame_radius, line, font) = (style.frame_radius(), style.line_width(), style.font());
        let radius = style.box_radius();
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
.line {{ fill: none; stroke: {ink}; stroke-width: {line}; }}
.return {{ stroke-dasharray: 6 4; }}
.muted {{ fill: {muted}; }}
</style>
<g font-family="{font}" font-size="16" fill="{ink}">
<rect class="frame" x="1" y="1" width="958" height="502" rx="{frame_radius}" stroke-width="{line}"/>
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
                hub(&mut svg, radius, center, store, connection, nodes);
            }
            Diagram::Nested {
                outer,
                container,
                summary,
                return_label,
                children,
            } => {
                nested(
                    &mut svg,
                    radius,
                    outer,
                    container,
                    summary,
                    return_label,
                    children,
                );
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

#[allow(clippy::too_many_arguments)]
fn rect(
    svg: &mut String,
    radius: u8,
    class: &str,
    x: usize,
    y: usize,
    width: usize,
    height: usize,
) {
    writeln!(
        svg,
        r#"<rect class="{class}" x="{x}" y="{y}" width="{width}" height="{height}" rx="{radius}"/>"#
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

fn hub(svg: &mut String, radius: u8, center: &str, store: &str, connection: &str, nodes: &[Node]) {
    rect(svg, radius, "panel", 260, 104, 440, 85);
    text(svg, 480, 134, center);
    rect(svg, radius, "frame", 278, 146, 404, 31);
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
        rect(svg, radius, "panel", x, 272, width, 144);
        text(svg, middle, 299, &node.name);
        text(svg, middle, 324, &node.role);
        for (index, member) in node.members.iter().enumerate() {
            let y = 335 + index * 34;
            rect(svg, radius, "frame", x + 12, y, width - 24, 29);
            text(svg, middle, y + 20, member);
        }
    }
    rect(svg, radius, "frame", 270, 208, 420, 30);
    text(svg, 480, 229, connection);
}

fn nested(
    svg: &mut String,
    radius: u8,
    outer: &str,
    container: &str,
    summary: &str,
    return_label: &str,
    children: &[Pane],
) {
    rect(svg, radius, "panel", 32, 104, 896, 339);
    rect(svg, radius, "frame", 56, 120, 800, 58);
    text(svg, 456, 144, outer);
    text(svg, 456, 166, summary);
    svg.push_str(
        r##"<path class="line" d="M456 178V216" marker-end="url(#arrow)"/>
"##,
    );
    rect(svg, radius, "frame", 56, 219, 800, 172);
    text(svg, 456, 246, container);

    let width = (760 - 16 * (children.len() - 1)) / children.len();
    for (index, child) in children.iter().enumerate() {
        let x = 76 + index * (width + 16);
        let middle = x + width / 2;
        rect(svg, radius, "panel", x, 261, width, 116);
        text(svg, middle, 286, &child.name);
        rect(svg, radius, "frame", x + 12, 297, width - 24, 66);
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
    rect(svg, radius, "frame", 252, 397, 408, 29);
    text(svg, 456, 418, return_label);
}
