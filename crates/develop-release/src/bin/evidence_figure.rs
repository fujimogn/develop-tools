use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::io::{Error, ErrorKind, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use toml::Spanned;
use toml::de::{DeTable, DeValue};

#[path = "evidence_figure/locale.rs"]
mod locale;
#[path = "evidence_figure/style.rs"]
mod style;
#[path = "evidence_figure/topology.rs"]
mod topology;

use locale::Locale;
use style::{Role, Style};

const USAGE: &str =
    "evidence-figure <input.toml> <output.svg> | render-pair <input.toml> | check-dir <directory>";
const INVALID: &str = "evidence_figure_invalid_input";
const THEMES: [&str; 2] = ["light", "dark"];

fn run(args: &[String]) -> Result<(), String> {
    match args {
        [flag] if matches!(flag.as_str(), "--help" | "-h") => {
            print!(
                "{}",
                develop_tools_core::cli_help::Help::new(
                    USAGE,
                    "Render TOML evidence figures and check committed SVG outputs.",
                    "render-pair writes <stem>-light.svg and <stem>-dark.svg beside its TOML. check-dir compares outputs byte for byte.",
                    "Generation replaces only its requested SVG outputs after validation. check-dir is read-only.",
                )
                .exit("0 = generated or matched; 1 = invalid input, I/O failure, or a missing or stale pair")
                .render(),
            );
            Ok(())
        }
        [command, directory] if command == "check-dir" => check_directory(Path::new(directory)),
        [command, input] if command == "render-pair" => render_pair(Path::new(input)),
        [input, output] => {
            let (input, output) = (Path::new(input), Path::new(output));
            if !has_extension(input, "toml") || !has_extension(output, "svg") {
                return Err(USAGE.to_owned());
            }
            validate_output(output)?;
            match render_file(input)? {
                Rendered::Single(svg) => {
                    write_svg(output, svg.as_bytes()).map_err(|error| io_error(output, &error))
                }
                Rendered::Pair(_) => Err(format!(
                    "{INVALID}: use render-pair for the light-dark input {}",
                    input.display()
                )),
            }
        }
        _ => Err(USAGE.to_owned()),
    }
}

fn validate_output(output: &Path) -> Result<(), String> {
    match fs::symlink_metadata(output) {
        Ok(meta) if !meta.is_file() => Err(format!(
            "{INVALID}: expected a regular output file: {}",
            output.display()
        )),
        Ok(_) => Ok(()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(io_error(output, &error)),
    }
}

enum Rendered {
    Single(String),
    Pair([String; 2]),
}

impl Rendered {
    fn outputs(self, source: &Path) -> Vec<(PathBuf, String)> {
        match self {
            Self::Single(svg) => vec![(source.with_extension("svg"), svg)],
            Self::Pair(pair) => THEMES
                .into_iter()
                .zip(pair)
                .map(|(theme, svg)| {
                    let mut name = source
                        .file_stem()
                        .expect("TOML filename has a stem")
                        .to_owned();
                    name.push(format!("-{theme}.svg"));
                    (source.with_file_name(name), svg)
                })
                .collect(),
        }
    }
}

fn render_pair(source: &Path) -> Result<(), String> {
    if !has_extension(source, "toml") {
        return Err(USAGE.to_owned());
    }
    let rendered = render_file(source)?;
    if !matches!(rendered, Rendered::Pair(_)) {
        return Err(format!(
            "{INVALID}: render-pair requires theme.mode = light-dark"
        ));
    }

    let outputs = rendered.outputs(source);
    for (output, _) in &outputs {
        validate_output(output)?;
        // A single-output TOML with this exact stem is the only other possible owner.
        let sibling = output.with_extension("toml");
        if sibling
            .try_exists()
            .map_err(|error| io_error(&sibling, &error))?
            && matches!(render_file(&sibling)?, Rendered::Single(_))
        {
            return Err(collision(output, source, &sibling));
        }
    }
    for (output, svg) in outputs {
        write_svg(&output, svg.as_bytes()).map_err(|error| io_error(&output, &error))?;
    }
    Ok(())
}

fn write_svg(output: &Path, bytes: &[u8]) -> std::io::Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    for _ in 0..32 {
        let sequence = NEXT.fetch_add(1, Ordering::Relaxed);
        let temporary = output.with_file_name(format!(
            ".evidence-figure-{}-{sequence}.tmp",
            std::process::id()
        ));
        let mut file = match fs::File::create_new(&temporary) {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        };
        let written = file.write_all(bytes);
        drop(file);
        // Replace the pathname only after writing all bytes. Existing hardlinks
        // keep their original inode, and concurrent readers see a complete SVG.
        let result = written.and_then(|()| fs::rename(&temporary, output));
        if result.is_err() {
            let _ = fs::remove_file(&temporary);
        }
        return result;
    }
    Err(Error::new(
        ErrorKind::AlreadyExists,
        "could not reserve a temporary SVG file",
    ))
}

fn has_extension(path: &Path, extension: &str) -> bool {
    path.extension().is_some_and(|value| value == extension)
}

fn check_directory(directory: &Path) -> Result<(), String> {
    let entries = fs::read_dir(directory).map_err(|error| io_error(directory, &error))?;
    let mut sources = BTreeSet::new();
    let mut existing = BTreeSet::new();
    for entry in entries {
        let path = entry.map_err(|error| io_error(directory, &error))?.path();
        if has_extension(&path, "toml") {
            sources.insert(path);
        } else if has_extension(&path, "svg") {
            existing.insert(path);
        }
    }
    if sources.is_empty() && existing.is_empty() {
        return Err(format!(
            "{INVALID}: no figure pairs in {}",
            directory.display()
        ));
    }

    let mut planned = BTreeMap::new();
    let mut paired_sources = BTreeSet::new();
    for source in sources {
        let rendered = render_file(&source)?;
        let is_pair = matches!(rendered, Rendered::Pair(_));
        if is_pair {
            paired_sources.insert(source.clone());
        }
        for (output, svg) in rendered.outputs(&source) {
            match planned.entry(output) {
                std::collections::btree_map::Entry::Vacant(entry) => {
                    entry.insert((source.clone(), svg, is_pair));
                }
                std::collections::btree_map::Entry::Occupied(entry) => {
                    return Err(collision(entry.key(), &entry.get().0, &source));
                }
            }
        }
    }
    // When a theme was removed, the planned single SVG may also be absent.
    // Report the unclaimed theme first so the recovery can address either intent.
    if let Some((output, source)) = existing
        .iter()
        .filter(|path| {
            !planned.contains_key(*path) && !paired_sources.contains(&path.with_extension("toml"))
        })
        .find_map(|path| themed_source(path).map(|source| (path, source)))
    {
        return Err(format!(
            "evidence_figure_orphaned_theme_svg: {}\nFor a theme pair, restore the light-dark declaration in {} and run evidence-figure render-pair {}. For a standalone SVG, restore {}. Remove the unclaimed SVG if it is no longer needed.",
            output.display(),
            source.display(),
            shell_quote(&source),
            output.with_extension("toml").display(),
        ));
    }
    for (output, (source, expected, is_pair)) in &planned {
        if *is_pair {
            validate_output(output)?;
        }
        match fs::read(output) {
            Ok(actual) if actual == expected.as_bytes() => {}
            Ok(_) => {
                return Err(stale_error(
                    "evidence_figure_stale",
                    source,
                    output,
                    *is_pair,
                ));
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {
                return Err(stale_error(
                    "evidence_figure_missing_svg",
                    source,
                    output,
                    *is_pair,
                ));
            }
            Err(error) => return Err(io_error(output, &error)),
        }
    }
    if let Some(output) = existing
        .into_iter()
        .find(|path| !planned.contains_key(path))
    {
        let source = output.with_extension("toml");
        if paired_sources.contains(&source) {
            return Err(format!(
                "evidence_figure_unexpected_svg: {} declares only light and dark outputs; remove the unclaimed SVG {}.",
                source.display(),
                output.display(),
            ));
        }
        return Err(format!(
            "evidence_figure_missing_toml: {}\nRestore the TOML source for {}.",
            source.display(),
            output.display(),
        ));
    }
    Ok(())
}

fn themed_source(output: &Path) -> Option<PathBuf> {
    let stem = output.file_stem()?.to_str()?;
    THEMES
        .iter()
        .find_map(|theme| stem.strip_suffix(theme)?.strip_suffix('-'))
        .filter(|source| !source.is_empty())
        .map(|source| output.with_file_name(format!("{source}.toml")))
}

fn collision(output: &Path, first: &Path, second: &Path) -> String {
    format!(
        "evidence_figure_output_collision: {} is claimed by {} and {}",
        output.display(),
        first.display(),
        second.display(),
    )
}

fn shell_quote(path: &Path) -> String {
    format!("'{}'", path.display().to_string().replace('\'', "'\\''"))
}

fn stale_error(code: &str, source: &Path, output: &Path, is_pair: bool) -> String {
    let invocation = if is_pair {
        format!("render-pair {}", shell_quote(source))
    } else {
        format!("{} {}", shell_quote(source), shell_quote(output))
    };
    format!(
        "{code}: {}\nRegenerate: evidence-figure {invocation}",
        output.display()
    )
}

fn io_error(path: &Path, error: &std::io::Error) -> String {
    format!("evidence_figure_io: {}: {error}", path.display())
}

fn render_file(path: &Path) -> Result<Rendered, String> {
    let file = fs::read_to_string(path).map_err(|error| io_error(path, &error))?;
    render(&file, path).map_err(|error| format!("{error} ({})", path.display()))
}

fn render(input: &str, source: &Path) -> Result<Rendered, String> {
    let parsed = DeTable::parse(input).map_err(|error| format!("{INVALID}: {error}"))?;
    let table = parsed.get_ref();
    let kind = field(table, "kind").and_then(DeValue::as_str);
    let locale = Locale::parse(table)?;
    let (style, pair) = Style::resolve(source, table)?;
    if let Some(kind @ ("hub" | "nested")) = kind {
        let topology = topology::Topology::parse(table, kind)?;
        return Ok(if pair {
            Rendered::Pair([
                topology.render(&style, false),
                topology.render(&style, true),
            ])
        } else {
            Rendered::Single(topology.render(&style, false))
        });
    }
    if pair && kind == Some("layout") {
        return Err(format!(
            "{INVALID}: theme.mode = light-dark is not available for layout"
        ));
    }
    let title = field_text(table, "title", 26)?;
    let subtitle = field_text(table, "subtitle", 40)?;
    let draw = |dark: bool| {
        let cv = Canvas {
            style: &style,
            dark,
            locale,
        };
        match kind {
            Some("comparison") => render_comparison(input, table, &title, &subtitle, &cv),
            Some("comparison-no-aa") => {
                render_comparison_without_aa(input, table, &title, &subtitle, &cv)
            }
            Some("match") => render_match(input, table, &title, &subtitle, &cv),
            Some("breakdown") => render_breakdown(table, &title, &subtitle, &cv),
            Some("layout") => render_layout(table, &title, &subtitle, &cv),
            _ => Err(format!(
                "{INVALID}: kind must be comparison, comparison-no-aa, match, breakdown, layout, hub or nested"
            )),
        }
    };
    if pair {
        Ok(Rendered::Pair([draw(false)?, draw(true)?]))
    } else {
        draw(false).map(Rendered::Single)
    }
}

/// What a non-topology figure draws with: the resolved style, the theme being
/// drawn, and the language of the fixed labels.
struct Canvas<'a> {
    style: &'a Style,
    dark: bool,
    locale: Locale,
}

impl Canvas<'_> {
    fn color(&self, role: Role) -> String {
        self.style.color(role, self.dark)
    }
}

impl std::ops::Deref for Canvas<'_> {
    type Target = Style;

    fn deref(&self) -> &Style {
        self.style
    }
}

// Size the text conservatively in half-em units for the Japanese font fallback.
fn short_text(value: &str, field: &str, max_units: usize) -> Result<String, String> {
    let units = value
        .chars()
        .map(|c| if c.is_ascii() { 1 } else { 2 })
        .sum::<usize>();
    if value.trim().is_empty()
        || value
            .chars()
            .any(|c| c.is_control() || matches!(c, '\u{fffe}' | '\u{ffff}'))
        || units > max_units * 2
    {
        return Err(format!(
            "{INVALID}: {field} must be nonempty single-line text (up to {max_units} full-width characters)"
        ));
    }
    Ok(xml_escape(value))
}

fn field<'a, 'i>(table: &'a DeTable<'i>, key: &str) -> Option<&'a DeValue<'i>> {
    table.get(key).map(Spanned::get_ref)
}

fn field_text(table: &DeTable<'_>, key: &str, max_units: usize) -> Result<String, String> {
    let value = field(table, key)
        .and_then(DeValue::as_str)
        .ok_or_else(|| format!("{INVALID}: {key} must be a string"))?;
    short_text(value, key, max_units)
}

fn xml_escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

const NUMBER_FORMAT: &str = "evidence_figure_number_format";
const NUMBER_RANGE: &str = "evidence_figure_number_range";
const MAX_DECIMAL_PLACES: u32 = 38;

#[derive(Clone, Copy)]
struct Decimal {
    mantissa: i128,
    places: u32,
}

impl Decimal {
    fn from_decimal(input: &str) -> Result<Self, &'static str> {
        let unsigned = input.trim_prefix(['+', '-']);
        let (integer, fraction) = match unsigned.split_once('.') {
            Some((integer, fraction)) if !fraction.is_empty() => (integer, fraction),
            Some(_) => return Err(NUMBER_FORMAT),
            None => (unsigned, ""),
        };
        if integer.is_empty()
            || !integer
                .bytes()
                .chain(fraction.bytes())
                .all(|b| b.is_ascii_digit())
        {
            return Err(NUMBER_FORMAT);
        }

        let integer = integer.trim_start_matches('0');
        let fraction = fraction.trim_end_matches('0');
        let places = u32::try_from(fraction.len()).map_err(|_| NUMBER_RANGE)?;
        if places > MAX_DECIMAL_PLACES {
            return Err(NUMBER_RANGE);
        }
        if integer.is_empty() && fraction.is_empty() {
            return Ok(Self {
                mantissa: 0,
                places: 0,
            });
        }
        let sign = if input.starts_with('-') { "-" } else { "" };
        let mantissa = format!("{sign}{integer}{fraction}")
            .parse()
            .map_err(|_| NUMBER_RANGE)?;
        Ok(Self { mantissa, places })
    }

    fn units_at(self, places: u32) -> Option<i128> {
        self.mantissa
            .checked_mul(10_i128.checked_pow(places - self.places)?)
    }
}

impl std::fmt::Display for Decimal {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.places == 0 {
            return self.mantissa.fmt(formatter);
        }
        let absolute = self.mantissa.unsigned_abs();
        let divisor = 10_u128.pow(self.places);
        let sign = if self.mantissa < 0 { "-" } else { "" };
        write!(
            formatter,
            "{sign}{}.{:0width$}",
            absolute / divisor,
            absolute % divisor,
            width = self.places as usize,
        )
    }
}

fn measurement(input: &str, table: &DeTable<'_>, key: &str) -> Result<Decimal, String> {
    let item = field(table, key)
        .and_then(DeValue::as_table)
        .ok_or_else(|| format!("{INVALID}: {key} must contain value and source"))?;
    let value = decimal_field(input, item, "value", &format!("{key}.value"))?;
    evidence_source(item, "source", &format!("{key}.source"))?;
    Ok(value)
}

fn decimal_field(
    input: &str,
    table: &DeTable<'_>,
    key: &str,
    label: &str,
) -> Result<Decimal, String> {
    // Use the source span because decoding TOML numbers removes separators.
    let format_error =
        || format!("{NUMBER_FORMAT}: {label} must be a plain decimal integer or fraction");
    let token = table
        .get(key)
        .filter(|value| matches!(value.get_ref(), DeValue::Integer(_) | DeValue::Float(_)))
        .and_then(|value| input.get(value.span()))
        .ok_or_else(format_error)?;
    Decimal::from_decimal(token).map_err(|code| {
        if code == NUMBER_FORMAT {
            format_error()
        } else {
            format!("{NUMBER_RANGE}: {label} must fit in i128 with at most {MAX_DECIMAL_PLACES} decimal places")
        }
    })
}

fn evidence_source<'a>(table: &'a DeTable<'_>, key: &str, label: &str) -> Result<&'a str, String> {
    field(table, key)
        .and_then(DeValue::as_str)
        .filter(|source| {
            source.rsplit_once(':').is_some_and(|(file, lines)| {
                let valid_line = |line: &str| line.parse::<u32>().is_ok_and(|n| n > 0);
                !file.is_empty()
                    && !file.chars().any(char::is_control)
                    && lines.split_once('-').map_or_else(
                        || valid_line(lines),
                        |(first, last)| valid_line(first) && valid_line(last),
                    )
            })
        })
        .ok_or_else(|| format!("{INVALID}: {label} must be file:line or file:first-last"))
}

fn display_source(table: &DeTable<'_>, key: &str, label: &str) -> Result<String, String> {
    short_text(evidence_source(table, key, label)?, label, 48)
}

fn start_svg(height: u32, title: &str, subtitle: &str, cv: &Canvas) -> String {
    let [paper, border, ink, muted] =
        [Role::Paper, Role::Border, Role::Ink, Role::Muted].map(|role| cv.color(role));
    let (radius, line, font) = (cv.frame_radius(), cv.line_width(), cv.font());
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="720" height="{height}" viewBox="0 0 720 {height}" role="img" aria-labelledby="title description">
<title id="title">{title}</title>
<desc id="description">{subtitle}</desc>
<rect x="1" y="1" width="718" height="{}" rx="{radius}" fill="{paper}" stroke="{border}" stroke-width="{line}"/>
<g font-family="{font}" fill="{ink}">
<text x="32" y="47" font-size="24" font-weight="700">{title}</text>
<text x="32" y="74" font-size="16" fill="{muted}">{subtitle}</text>
"##,
        height - 2
    )
}

fn improvement_label(
    locale: Locale,
    summary: &str,
    metric: &str,
    before: i128,
    after: i128,
) -> String {
    if summary == "speedup" && after > 0 {
        locale.faster(before as f64 / after as f64)
    } else {
        format!(
            "{metric} −{:.2}%",
            (before - after) as f64 / before as f64 * 100.0
        )
    }
}

fn bar_width(value: i128, largest: i128) -> f64 {
    656.0 * (value as f64 / largest as f64)
}

fn render_comparison(
    input: &str,
    table: &DeTable<'_>,
    title: &str,
    subtitle: &str,
    cv: &Canvas,
) -> Result<String, String> {
    let metric = field_text(table, "metric", 28)?;
    let unit = field_text(table, "unit", 8)?;
    let before = measurement(input, table, "before")?;
    let after = measurement(input, table, "after")?;
    let aa = measurement(input, table, "aa")?;
    if before.mantissa <= 0 || after.mantissa < 0 || aa.mantissa < 0 {
        return Err(format!(
            "{INVALID}: before must be positive; after and aa must be nonnegative"
        ));
    }
    let summary = field(table, "summary")
        .and_then(DeValue::as_str)
        .filter(|summary| matches!(*summary, "speedup" | "percent"))
        .ok_or_else(|| format!("{INVALID}: summary must be speedup or percent"))?;
    let supplied = if field(table, "ab").is_some() || field(table, "ba").is_some() {
        Some([
            measurement(input, table, "ab")?,
            measurement(input, table, "ba")?,
        ])
    } else {
        None
    };
    let places = [before, after, aa]
        .into_iter()
        .chain(supplied.into_iter().flatten())
        .map(|value| value.places)
        .max()
        .unwrap_or(0);
    let align = |value: Decimal, field: &str| {
        value.units_at(places).ok_or_else(|| format!(
            "{NUMBER_RANGE}: {field}.value overflows i128 when aligned to {places} decimal places"
        ))
    };
    let before_units = align(before, "before")?;
    let after_units = align(after, "after")?;
    let aa_units = align(aa, "aa")?;
    // Both bar values are nonnegative, so their signed difference fits in i128.
    let difference = before_units - after_units;
    let paired = match supplied {
        Some([ab, ba]) => [align(ab, "ab")?, align(ba, "ba")?],
        None => [difference; 2],
    };
    let (conclusion, color) = if paired
        .iter()
        .all(|&delta| -aa_units <= delta && delta <= aa_units)
    {
        (cv.locale.within_aa(), Role::Unchanged)
    } else if paired.iter().all(|&delta| delta > aa_units) && difference > 0 {
        (
            improvement_label(cv.locale, summary, &metric, before_units, after_units),
            Role::Better,
        )
    } else if paired.iter().all(|&delta| delta < -aa_units) && difference < 0 {
        (cv.locale.increased(&metric), Role::Worse)
    } else {
        (cv.locale.not_confirmed(), Role::Unchanged)
    };
    let color = cv.color(color);
    let aa_label = cv.locale.aa_max(&aa, &unit);
    let [rule, muted] = [Role::Rule, Role::Muted].map(|role| cv.color(role));
    let mut svg = start_svg(348, title, subtitle, cv);
    let heading = cv.locale.lower_is_better(&metric);
    writeln!(
        svg,
        r##"<text x="32" y="111" font-size="16" font-weight="600">{heading}</text>"##
    )
    .unwrap();
    write_comparison_bars(
        &mut svg,
        &unit,
        [(before, before_units), (after, after_units)],
        cv,
    );
    writeln!(
        svg,
        r##"<path d="M32 264H688" stroke="{rule}"/>
<text x="32" y="297" font-size="22" font-weight="700" fill="{color}">{conclusion}</text>
<text x="32" y="325" font-size="15" fill="{muted}">{aa_label}</text>"##
    )
    .unwrap();
    Ok(finish(svg))
}

fn write_comparison_bars(
    svg: &mut String,
    unit: &str,
    [(before, before_units), (after, after_units)]: [(Decimal, i128); 2],
    cv: &Canvas,
) {
    let largest = before_units.max(after_units).max(1);
    let track = cv.color(Role::Track);
    for (label, value, units, color, y) in [
        (cv.locale.before(), before, before_units, Role::Neutral, 151),
        (cv.locale.after(), after, after_units, Role::Accent, 211),
    ] {
        let width = bar_width(units, largest);
        let color = cv.color(color);
        writeln!(
            svg,
            r##"<text x="32" y="{y}" font-size="16" font-weight="600">{label}</text>
<text x="688" y="{y}" text-anchor="end" font-size="18" font-weight="700">{value} {unit}</text>
<rect x="32" y="{}" width="656" height="14" rx="7" fill="{track}"/>
<rect x="32" y="{}" width="{width:.2}" height="14" rx="7" fill="{color}"/>"##,
            y + 10,
            y + 10
        )
        .unwrap();
    }
}

fn allowed_fields(table: &DeTable<'_>, label: &str, allowed: &[&str]) -> Result<(), String> {
    if let Some(key) = table
        .keys()
        .find(|key| !allowed.contains(&key.get_ref().as_ref()))
    {
        return Err(format!(
            "{INVALID}: unexpected {label} field {}",
            key.get_ref()
        ));
    }
    Ok(())
}

fn named_table<'a, 'i>(table: &'a DeTable<'i>, key: &str) -> Result<&'a DeTable<'i>, String> {
    field(table, key)
        .and_then(DeValue::as_table)
        .ok_or_else(|| format!("{INVALID}: {key} must be a table"))
}

fn render_comparison_without_aa(
    input: &str,
    table: &DeTable<'_>,
    title: &str,
    subtitle: &str,
    cv: &Canvas,
) -> Result<String, String> {
    allowed_fields(
        table,
        "comparison-no-aa",
        &[
            "kind", "locale", "title", "subtitle", "metric", "unit", "before", "after", "theme",
        ],
    )?;
    let metric = field_text(table, "metric", 28)?;
    let unit = field_text(table, "unit", 8)?;
    let read_value = |key: &str| {
        let item = named_table(table, key)?;
        allowed_fields(item, key, &["value", "source"])?;
        let value = decimal_field(input, item, "value", &format!("{key}.value"))?;
        if value.mantissa < 0 {
            return Err(format!("{INVALID}: {key}.value must be nonnegative"));
        }
        let source = display_source(item, "source", &format!("{key}.source"))?;
        Ok((value, source))
    };
    let (before, before_source) = read_value("before")?;
    let (after, after_source) = read_value("after")?;
    let places = before.places.max(after.places);
    let units = |value: Decimal, label: &str| {
        value.units_at(places).ok_or_else(|| {
            format!("{NUMBER_RANGE}: {label}.value overflows i128 at {places} decimal places")
        })
    };

    let [rule, muted] = [Role::Rule, Role::Muted].map(|role| cv.color(role));
    let missing = cv.locale.aa_missing();
    let before_label = cv.locale.before_source(&before_source);
    let after_label = cv.locale.after_source(&after_source);
    let mut svg = start_svg(363, title, subtitle, cv);
    writeln!(
        svg,
        r#"<text x="32" y="111" font-size="16" font-weight="600">{metric}</text>"#
    )
    .unwrap();
    write_comparison_bars(
        &mut svg,
        &unit,
        [
            (before, units(before, "before")?),
            (after, units(after, "after")?),
        ],
        cv,
    );
    writeln!(
        svg,
        r##"<path d="M32 254H688" stroke="{rule}"/>
<text x="32" y="283" font-size="18" font-weight="700">{missing}</text>
<text x="32" y="315" font-size="12" fill="{muted}">{before_label}</text>
<text x="32" y="337" font-size="12" fill="{muted}">{after_label}</text>"##
    )
    .unwrap();
    Ok(finish(svg))
}

fn count_games(table: &DeTable<'_>, key: &str) -> Result<i128, String> {
    count(field(table, key), key)
}

fn count(value: Option<&DeValue<'_>>, label: &str) -> Result<i128, String> {
    value
        .and_then(DeValue::as_integer)
        .filter(|value| value.radix() == 10)
        .and_then(|value| value.as_str().parse::<i64>().ok())
        .filter(|&count| count >= 0)
        .map(i128::from)
        .ok_or_else(|| format!("{INVALID}: {label} must be a nonnegative decimal integer"))
}

fn confidence_interval(
    input: &str,
    table: &DeTable<'_>,
    locale: Locale,
) -> Result<[String; 4], String> {
    allowed_fields(
        table,
        "interval",
        &["rate", "level", "lower", "upper", "method", "source"],
    )?;
    let label = match field(table, "rate").and_then(DeValue::as_str) {
        Some("win_rate") => locale.win_rate(),
        Some("score_rate") => locale.score_rate(),
        _ => {
            return Err(format!(
                "{INVALID}: interval.rate must be win_rate or score_rate"
            ));
        }
    };
    let percentage = |key: &str| {
        let name = format!("interval.{key}");
        let decimal = decimal_field(input, table, key, &name)?;
        let divisor = 10_i128.pow(decimal.places);
        let whole = decimal.mantissa / divisor;
        if decimal.mantissa < 0 || whole > 100 || (whole == 100 && decimal.mantissa % divisor != 0)
        {
            return Err(format!("{INVALID}: {name} must be between 0 and 100"));
        }
        Ok(decimal)
    };
    let level = percentage("level")?;
    let lower = percentage("lower")?;
    let upper = percentage("upper")?;
    let places = lower.places.max(upper.places);
    let lower_units = lower
        .units_at(places)
        .ok_or_else(|| format!("{NUMBER_RANGE}: interval.lower overflows when aligned"))?;
    let upper_units = upper
        .units_at(places)
        .ok_or_else(|| format!("{NUMBER_RANGE}: interval.upper overflows when aligned"))?;
    if level.mantissa == 0
        || (level.places == 0 && level.mantissa == 100)
        || lower_units > upper_units
    {
        return Err(format!(
            "{INVALID}: interval requires 0 < level < 100 and lower <= upper"
        ));
    }
    let method = field_text(table, "method", 38)?;
    let source = display_source(table, "source", "interval.source")?;
    Ok([
        locale.interval_title(label, &level),
        locale.interval_range(&lower, &upper),
        locale.interval_method(&method),
        locale.interval_source(&source),
    ])
}

fn registered_verdict(table: &DeTable<'_>, locale: Locale) -> Result<[String; 4], String> {
    allowed_fields(table, "verdict", &["value", "protocol_source", "source"])?;
    let value = field_text(table, "value", 30)?;
    let protocol = display_source(table, "protocol_source", "verdict.protocol_source")?;
    let source = display_source(table, "source", "verdict.source")?;
    Ok([
        locale.verdict_title(),
        locale.verdict_result(&value),
        locale.protocol_source(&protocol),
        locale.verdict_source(&source),
    ])
}

fn render_match(
    input: &str,
    table: &DeTable<'_>,
    title: &str,
    subtitle: &str,
    cv: &Canvas,
) -> Result<String, String> {
    allowed_fields(
        table,
        "match",
        &[
            "kind",
            "locale",
            "title",
            "subtitle",
            "conditions",
            "conditions_source",
            "wins",
            "losses",
            "draws",
            "counts_source",
            "interval",
            "verdict",
            "theme",
        ],
    )?;
    let conditions = field_text(table, "conditions", 40)?;
    let conditions_source = display_source(table, "conditions_source", "conditions_source")?;
    let counts_source = display_source(table, "counts_source", "counts_source")?;
    let wins = count_games(table, "wins")?;
    let losses = count_games(table, "losses")?;
    let draws = count_games(table, "draws")?;
    let games = wins + losses + draws;
    if games == 0 {
        return Err(format!("{INVALID}: total games must be positive"));
    }
    let [summary, detail, method_or_protocol, source] =
        match (field(table, "interval"), field(table, "verdict")) {
            (Some(_), None) => {
                confidence_interval(input, named_table(table, "interval")?, cv.locale)?
            }
            (None, Some(_)) => registered_verdict(named_table(table, "verdict")?, cv.locale)?,
            _ => {
                return Err(format!(
                    "{INVALID}: match requires exactly one of interval or verdict"
                ));
            }
        };

    let rate = (wins * 10_000 + games / 2) / games;
    let [rule, muted, track] = [Role::Rule, Role::Muted, Role::Track].map(|role| cv.color(role));
    let conditions_label = cv.locale.conditions_source(&conditions_source);
    let headline = cv.locale.headline_rate(rate / 100, rate % 100);
    let games_label = cv.locale.games(games);
    let counts_label = cv.locale.counts_source(&counts_source);
    let mut svg = start_svg(450, title, subtitle, cv);
    writeln!(
        svg,
        r##"<text x="32" y="108" font-size="16">{conditions}</text>
<text x="32" y="129" font-size="12" fill="{muted}">{conditions_label}</text>
<text x="32" y="164" font-size="22" font-weight="700">{headline}</text>
<text x="688" y="164" text-anchor="end" font-size="16">{games_label}</text>"##
    )
    .unwrap();
    for (index, (count, color, y)) in [
        (wins, Role::Accent, 193),
        (losses, Role::Worse, 227),
        (draws, Role::Neutral, 261),
    ]
    .into_iter()
    .enumerate()
    {
        let label = cv.locale.outcome(index);
        let width = bar_width(count, games);
        let color = cv.color(color);
        writeln!(
            svg,
            r##"<text x="32" y="{y}" font-size="15">{count} {label}</text>
<rect x="32" y="{}" width="656" height="8" rx="4" fill="{track}"/>
<rect x="32" y="{}" width="{width:.2}" height="8" rx="4" fill="{color}"/>"##,
            y + 6,
            y + 6
        )
        .unwrap();
    }
    writeln!(
        svg,
        r##"<text x="32" y="300" font-size="12" fill="{muted}">{counts_label}</text>
<path d="M32 317H688" stroke="{rule}"/>
<text x="32" y="347" font-size="18" font-weight="700">{summary}</text>
<text x="32" y="374" font-size="15">{detail}</text>
<text x="32" y="399" font-size="12" fill="{muted}">{method_or_protocol}</text>
<text x="32" y="422" font-size="12" fill="{muted}">{source}</text>"##
    )
    .unwrap();
    Ok(finish(svg))
}

/// The roles a breakdown category may take, named as in `[theme]`.
const CATEGORY_ROLES: [(&str, Role); 4] = [
    ("better", Role::Better),
    ("neutral", Role::Neutral),
    ("unchanged", Role::Unchanged),
    ("worse", Role::Worse),
];

/// One array of tables whose length is within `range`.
fn table_array<'a, 'i>(
    table: &'a DeTable<'i>,
    key: &str,
    range: std::ops::RangeInclusive<usize>,
) -> Result<Vec<&'a DeTable<'i>>, String> {
    let error = || {
        format!(
            "{INVALID}: {key} requires {}–{} tables",
            range.start(),
            range.end()
        )
    };
    let items = field(table, key)
        .and_then(DeValue::as_array)
        .filter(|items| range.contains(&items.len()))
        .ok_or_else(error)?;
    items
        .iter()
        .map(|item| item.get_ref().as_table().ok_or_else(error))
        .collect()
}

fn render_breakdown(
    table: &DeTable<'_>,
    title: &str,
    subtitle: &str,
    cv: &Canvas,
) -> Result<String, String> {
    allowed_fields(
        table,
        "breakdown",
        &[
            "kind",
            "locale",
            "title",
            "subtitle",
            "unit",
            "categories",
            "rows",
            "theme",
        ],
    )?;
    let unit = field_text(table, "unit", 6)?;
    let mut categories = Vec::new();
    for category in table_array(table, "categories", 2..=4)? {
        allowed_fields(category, "categories", &["name", "role"])?;
        let name = field_text(category, "name", 6)?;
        let &(role_name, role) = field(category, "role")
            .and_then(DeValue::as_str)
            .and_then(|role| CATEGORY_ROLES.iter().find(|(name, _)| *name == role))
            .ok_or_else(|| {
                format!("{INVALID}: categories.role must be better, neutral, unchanged or worse")
            })?;
        if categories
            .iter()
            .any(|(_, other, _): &(String, &str, Role)| *other == role_name)
        {
            return Err(format!(
                "{INVALID}: categories.role {role_name} is used twice; each category needs its own role"
            ));
        }
        categories.push((name, role_name, role));
    }
    let mut rows = Vec::new();
    for row in table_array(table, "rows", 1..=4)? {
        allowed_fields(row, "rows", &["label", "counts", "note", "source"])?;
        let label = field_text(row, "label", 20)?;
        let counts = field(row, "counts")
            .and_then(DeValue::as_array)
            .filter(|counts| counts.len() == categories.len())
            .ok_or_else(|| {
                format!(
                    "{INVALID}: rows.counts must list one count for each of the {} categories",
                    categories.len()
                )
            })?
            .iter()
            .map(|value| count(Some(value.get_ref()), "rows.counts"))
            .collect::<Result<Vec<_>, _>>()?;
        let total = counts.iter().sum::<i128>();
        if total == 0 {
            return Err(format!("{INVALID}: rows total must be positive"));
        }
        let note = field_text(row, "note", 40)?;
        let source = display_source(row, "source", "rows.source")?;
        rows.push((label, counts, total, note, source));
    }

    // Rows share one scale, so a row with fewer items draws a shorter bar
    // instead of looking as large as the others.
    let largest = rows.iter().map(|row| row.2).max().unwrap_or(1);
    let colors = categories
        .iter()
        .map(|&(_, _, role)| cv.color(role))
        .collect::<Vec<_>>();
    let [paper, rule, muted, track] =
        [Role::Paper, Role::Rule, Role::Muted, Role::Track].map(|role| cv.color(role));
    let height = 244 + 152 * (rows.len() as u32 - 1);
    let mut svg = start_svg(height, title, subtitle, cv);
    for (index, (label, counts, total, note, source)) in rows.iter().enumerate() {
        let y = 114 + 152 * index as u32;
        let total_label = cv.locale.total(*total, &unit);
        writeln!(
            svg,
            r##"<text x="32" y="{y}" font-size="16" font-weight="600">{label}</text>
<text x="688" y="{y}" text-anchor="end" font-size="16" font-weight="700">{total_label}</text>
<rect x="32" y="{}" width="656" height="20" fill="{track}"/>"##,
            y + 12
        )
        .unwrap();
        let mut start = 0;
        let mut boundaries = Vec::new();
        for (&count, color) in counts.iter().zip(&colors) {
            if count == 0 {
                continue;
            }
            let (left, right) = (bar_width(start, largest), bar_width(start + count, largest));
            if start > 0 {
                boundaries.push(32.0 + left);
            }
            writeln!(
                svg,
                r##"<rect x="{:.2}" y="{}" width="{:.2}" height="20" fill="{color}"/>"##,
                32.0 + left,
                y + 12,
                right - left
            )
            .unwrap();
            start += count;
        }
        for x in boundaries {
            writeln!(
                svg,
                r##"<path d="M{x:.2} {}v20" stroke="{paper}" stroke-width="2"/>"##,
                y + 12
            )
            .unwrap();
        }
        // The counts are text, so a category with no items is still shown.
        let mut legend = String::new();
        for (index, (((name, _, _), &count), color)) in
            categories.iter().zip(counts).zip(&colors).enumerate()
        {
            let gap = if index == 0 { "" } else { r#" dx="18""# };
            write!(
                legend,
                r##"<tspan{gap} fill="{color}">■</tspan> {name} {count}"##
            )
            .unwrap();
        }
        let source_label = cv.locale.breakdown_source(source);
        writeln!(
            svg,
            r##"<text x="32" y="{}" font-size="14">{legend}</text>
<text x="32" y="{}" font-size="15">{note}</text>
<text x="32" y="{}" font-size="12" fill="{muted}">{source_label}</text>"##,
            y + 56,
            y + 81,
            y + 102
        )
        .unwrap();
        if index + 1 < rows.len() {
            writeln!(svg, r##"<path d="M32 {}H688" stroke="{rule}"/>"##, y + 122).unwrap();
        }
    }
    Ok(finish(svg))
}

fn render_layout(
    table: &DeTable<'_>,
    title: &str,
    subtitle: &str,
    cv: &Canvas,
) -> Result<String, String> {
    let caption = field_text(table, "caption", 48)?;
    let regions = field(table, "regions")
        .and_then(DeValue::as_array)
        .filter(|regions| regions.len() == 2)
        .ok_or_else(|| format!("{INVALID}: layout requires two regions (working, persistent)"))?;
    let boxes = |region: &DeTable<'_>| -> Result<Vec<String>, String> {
        let items = field(region, "boxes")
            .and_then(DeValue::as_array)
            .filter(|items| (1..=6).contains(&items.len()))
            .ok_or_else(|| format!("{INVALID}: each region requires 1–6 boxes"))?;
        items
            .iter()
            .map(|item| {
                let value = item
                    .get_ref()
                    .as_str()
                    .ok_or_else(|| format!("{INVALID}: box must be a string"))?;
                short_text(value, "box", 19)
            })
            .collect()
    };
    let regions = regions
        .iter()
        .zip(["working", "persistent"])
        .map(|(region, role)| {
            let region = region
                .get_ref()
                .as_table()
                .filter(|region| field(region, "role").and_then(DeValue::as_str) == Some(role))
                .ok_or_else(|| format!("{INVALID}: expected region role {role}"))?;
            Ok((field_text(region, "name", 14)?, boxes(region)?))
        })
        .collect::<Result<Vec<_>, String>>()?;
    let rows = regions
        .iter()
        .map(|(_, boxes)| boxes.len())
        .max()
        .unwrap_or(1) as u32;
    let region_height = 60 + rows * 50;
    let mut svg = start_svg(162 + region_height, title, subtitle, cv);
    let link_y = 101 + region_height / 2;
    let [neutral, surface, muted] =
        [Role::Neutral, Role::Surface, Role::Muted].map(|role| cv.color(role));
    let (line, panel_radius, box_radius) = (cv.line_width(), cv.panel_radius(), cv.box_radius());
    writeln!(svg, r##"<path d="M340 {link_y}H380" stroke="{neutral}" stroke-width="{line}" stroke-dasharray="5 4"/>"##).unwrap();
    for ((name, labels), (x, fill, border)) in regions.iter().zip([
        (32, Role::Working, Role::WorkingBorder),
        (380, Role::Persistent, Role::PersistentBorder),
    ]) {
        let (fill, border) = (cv.color(fill), cv.color(border));
        writeln!(svg, r##"<rect x="{x}" y="101" width="308" height="{region_height}" rx="{panel_radius}" fill="{fill}" stroke="{border}" stroke-width="{line}"/>
<text x="{}" y="138" font-size="19" font-weight="700">{name}</text>"##, x + 17).unwrap();
        for (index, label) in labels.iter().enumerate() {
            let y = 151 + index * 50;
            writeln!(svg, r##"<rect x="{}" y="{y}" width="274" height="36" rx="{box_radius}" fill="{surface}" stroke="{border}"/>
<text x="{}" y="{}" font-size="15" font-weight="600">{label}</text>"##, x + 17, x + 29, y + 23).unwrap();
        }
    }
    writeln!(
        svg,
        r##"<text x="32" y="{}" font-size="14" fill="{muted}">{caption}</text>"##,
        139 + region_height
    )
    .unwrap();
    Ok(finish(svg))
}

fn finish(mut svg: String) -> String {
    svg.push_str("</g>\n</svg>\n");
    svg
}

fn main() -> std::process::ExitCode {
    let args: Vec<_> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            std::process::ExitCode::FAILURE
        }
    }
}
